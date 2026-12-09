//! paths — **Unique location** for configuration, data, and state files (WINDOWS-PORT.md §D1).
//!
//! Zero dependencies. In the layer structure of ARCHITECTURE §1, place it on the same bottom layer as `i18n` / `theme_core`.
//!
//! ## Why do we need this crate?
//!
//! Previously, `~/Library/Application Support/mycoder/...` was spread across 9 files, and direct reading of `HOME` was
//! There were 19 locations. This is a **current bug in Linux** before it is an obstacle to Windows porting, and when booting under Linux
//! Create a macOS directory name (`Library/Application Support`) on Linux.
//!
//! ## Golden rule (WINDOWS-PORT.md §D8)
//!
//! **The return value on macOS does not change a single character. ** It is an accident that existing users' settings, DB, and thread history are moved.
//! Therefore, all paths of mac are fixed with unit test.
//!
//! ## Design for testability (important)
//!
//! The core of the branch is the `*_on` internal function, which receives `Platform` and the environment variable acquisition function as arguments.
//! = **You can also test macOS path generation on Windows and Linux. **
//!
//! If you write the test with `#[cfg(target_os = "macos")]`, the expected value for mac will be
//! Not verified, Windows/Linux CI cannot guarantee that "**mac is not broken**".
//! Since changing the W phase enters the shared code, it should be able to be stopped mechanically.
//!
//! ## Replacement port
//!
//! If you put one `MYCODER_HOME`, all config/data/state/cache will be replaced from the root
//! (because the test does not touch real user data). Individual compatibility variables
//! (`MYCODER_LOG_DIR` / `MYCODER_CRASH_DIR` / `MYCODER_SHELL_PATH_CACHE` / `MYCODER_GUI_SOCK`)
//! also works as before.
//!
//! **The document folder ([`documents_dir`]) is not involved in `MYCODER_HOME`. ** That's not the state of the app.
//! Place `MYCODER_DOCUMENTS_DIR` separately for the tests you want to isolate in the user's artifact storage area.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The app directory name. This is also the end of `Library/Application Support/mycoder` on macOS.
const APP: &str = "mycoder";

/// Platform distinctions that change how paths are determined.
///
/// `target_os` Represents the "style of passing" rather than itself. Unix other than Linux (BSD, etc.)
/// Posted in [`Platform::Linux`] as it follows XDG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    /// The platform you are running on.
    pub fn current() -> Platform {
        Platform::Linux
    }
}

/// Read the real environment variables. The test replaces a function with the same form as this.
fn real_var(key: &str) -> Option<OsString> {
    if let Some(value) = std::env::var_os(key) {
        return Some(value);
    }
    // Backward compatibility: scripts written for the previous brand still set
    // NECODER_* variables. The new name always wins when both are present.
    if let Some(suffix) = key.strip_prefix("MYCODER_") {
        return std::env::var_os(format!("NECODER_{suffix}"));
    }
    None
}

// ---------------------------------------------------------------------------
// Public API (caller only uses this)
// ---------------------------------------------------------------------------

/// Home directory.
///
/// `HOME` for macOS/Linux. Windows is `USERPROFILE` → (if not) `HOMEDRIVE`+`HOMEPATH` →
/// Finally, look at `HOME` (set by Git Bash / MSYS).
pub fn home_dir() -> Option<PathBuf> {
    home_on(Platform::current(), &real_var)
}

/// A place for things that people edit (settings.json / keymap.json / themes).
///
/// Reasons for using Roaming on Windows: It is synchronized to the server in a domain environment, and the settings are attached to other machines.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_on(Platform::current(), &real_var)
}

/// A place for things that the machine reads and writes (mycoder.db/blobs).
///
/// Reasons to use Local on Windows: **Roaming DBs and blobs that can be several hundred MB kills logon**
/// (Listed in profile synchronization in domain environment). “Settings edited by humans = Roaming / Settings written by machines = Local”
/// is Windows etiquette.
pub fn data_dir() -> Option<PathBuf> {
    data_dir_on(Platform::current(), &real_var)
}

/// Place for status (logs/crashes). Local, same as data on Windows.
pub fn state_dir() -> Option<PathBuf> {
    state_dir_on(Platform::current(), &real_var)
}

/// Location for cache that can be discarded.
pub fn cache_dir() -> Option<PathBuf> {
    cache_dir_on(Platform::current(), &real_var)
}

/// Control IPC mouth.
///
/// - macOS: `~/.mycoder/gui.sock` (short path that fits in `SUN_LEN` ~104B)
/// - Linux: `$XDG_RUNTIME_DIR/mycoder/gui.sock` (same as mac if not `~/.mycoder/gui.sock`)
/// - Windows: `\\.\pipe\mycoder-gui-<user>` (**named pipe**. TCP loopback is
///   I won't take it because it will get hit and the "single path of operations that should be protected" will be broken., §D2)
pub fn runtime_socket() -> Option<PathBuf> {
    runtime_socket_on(Platform::current(), &real_var)
}

/// "mycoder Dev.app" for verification (LSEnvironment of `scripts/bundle-mac.sh release dev`, Info.plist is
/// Is it running as `MYCODER_DEV_BUNDLE`)? The Dev version divides the status into `MYCODER_HOME` and the commonly used
/// I'm running it side by side with mycoder, so I won't touch anything shared with regular users: my own updates (running
/// If you replace .app with the release version, the entire LSEnvironment will disappear and common data will be shared from the next startup),
/// Location for `mycodercli`'s sim (/usr/local/bin)/agent skills.
pub fn is_dev_bundle() -> bool {
    real_var("MYCODER_DEV_BUNDLE").is_some()
}

/// User's **Documents folder** (parent of Chat mode artifacts `docs/CHAT.md` §2.2).
///
/// - macOS: `~/Documents` (Display name in Finder is "Document". Actual path remains in English)
/// - Linux: `XDG_DOCUMENTS_DIR` for `user-dirs.dirs` (`~/documents` in Japanese environments). If not, `~/Documents`
/// - Windows: **The caller draws and passes Known Folder (`FOLDERID_Documents`)**. OneDrive backup
///   If on, the entity is redirected to `OneDrive\Documents`, and `%USERPROFILE%\Documents`'s
///   The decisive blow is off. This crate has zero dependencies, so it can't call Win32 — only kill it decisively if it's not passed.
///
/// Replaceable with `MYCODER_DOCUMENTS_DIR` (for testing and isolation runs). Don't get involved in `MYCODER_HOME`.
pub fn documents_dir(windows_known_folder: Option<PathBuf>) -> Option<PathBuf> {
    documents_dir_on(
        Platform::current(),
        &real_var,
        &|path| std::fs::read_to_string(path).ok(),
        windows_known_folder,
    )
}

/// User settings `settings.json`.
pub fn settings_file() -> Option<PathBuf> {
    Some(config_dir()?.join("settings.json"))
}

/// User keymap `keymap.json`.
pub fn keymap_file() -> Option<PathBuf> {
    Some(config_dir()?.join("keymap.json"))
}

/// Task ledger / Thread history DB.
pub fn db_file() -> Option<PathBuf> {
    Some(data_dir()?.join("mycoder.db"))
}

/// Location for checkpoint blobs.
pub fn blobs_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("blobs"))
}

/// Location related to external ACP agent (registry cache/version npm adapter deployment destination).
pub fn external_agents_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("external_agents"))
}

/// A place for mycoder to put his own tools (Settings "Installation" / 2026-10-19).
/// `node/` (as is from the official Node.js distribution) and `npm/` (mycoder put it in `npm install -g --prefix`)
/// Agent CLI). Add to the end of PATH of mycoder at startup ([`host`]
/// `append_toolchain_to_path`) = Items in the computer are used first.
pub fn toolchain_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("toolchain"))
}

/// ACP public registry cache file. Can be replaced with `MYCODER_ACP_REGISTRY_CACHE` (for testing).
pub fn acp_registry_cache() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_ACP_REGISTRY_CACHE") {
        return Some(PathBuf::from(path));
    }
    Some(
        external_agents_dir()?
            .join("registry")
            .join("registry.json"),
    )
}

/// Log storage. Can be replaced with `MYCODER_LOG_DIR` (compatible).
pub fn logs_dir() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_LOG_DIR") {
        return Some(PathBuf::from(path));
    }
    Some(state_dir()?.join("logs"))
}

/// Location for crash logs. Can be replaced with `MYCODER_CRASH_DIR` (compatible).
pub fn crashes_dir() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_CRASH_DIR") {
        return Some(PathBuf::from(path));
    }
    Some(state_dir()?.join("crashes"))
}

/// PATH cache for login shell. Can be replaced with `MYCODER_SHELL_PATH_CACHE` (compatible).
///
/// **`None`** on Windows. Windows does not have a concept of PATH for login shell, and the environment variable PATH is
/// Since it is inherited as is to the child process, there is no object to cache (§D1).
pub fn shell_path_cache() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_SHELL_PATH_CACHE") {
        return Some(PathBuf::from(path));
    }
    shell_path_cache_on(Platform::current(), &real_var)
}

/// Convert the existing path into "**canonical form that can be used for comparison**".
///
/// I used to normalize the Windows verbatim format (`\\?\C:\…`) (2026-08-22, git status
/// Actual damage not colored). I returned to using `std::fs::canonicalize` as is by dedicating it to Linux.
/// Always call through this function (future normalization insertion point).
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// Version that returns the original path as is if [`canonicalize`] fails (for places that handle non-existent paths).
pub fn canonicalize_or_keep(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// ---------------------------------------------------------------------------
// Internal (inject and call Platform and environment variables from the test)
// ---------------------------------------------------------------------------

/// `MYCODER_HOME` (total replacement port). If set, all config/data/state/cache will be here.
fn mycoder_home_on(var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    var("MYCODER_HOME").map(PathBuf::from)
}

fn home_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    match platform {
        Platform::MacOs | Platform::Linux => var("HOME").map(PathBuf::from),
        Platform::Windows => var("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| {
                // USERPROFILE may not exist in a domain environment.
                let drive = var("HOMEDRIVE")?;
                let path = var("HOMEPATH")?;
                let mut joined = drive;
                joined.push(path);
                Some(PathBuf::from(joined))
            })
            // This may be the only option if started via Git Bash / MSYS.
            .or_else(|| var("HOME").map(PathBuf::from)),
    }
}

/// macOS app support directory. **Do not change this string** (§D8).
fn macos_support_dir(app: &str, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    Some(
        home_on(Platform::MacOs, var)?
            .join("Library/Application Support")
            .join(app),
    )
}

/// Absolute path determination in the sense of POSIX (starting with `/`).
///
/// Do not use **`Path::is_absolute()`. ** That is determined by the "rules of the running OS", so
/// When testing Linux behavior on Windows, `/custom/config` is considered a "relative path" and crashes
/// (Actually stepped on 2026-08-22). This crate is ``in the style of the target Platform, not the running OS.''
/// Because it is there to determine the path, the judgment side does not depend on the running OS.
fn is_posix_absolute(value: &OsString) -> bool {
    value.to_string_lossy().starts_with('/')
}

/// XDG directory. If there is `$<variable>` then that, otherwise `~/<fallback>`.
fn xdg_dir(
    variable: &str,
    fallback: &str,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let base = match var(variable) {
        // XDG specification: If a relative path is included, treat it as "unset"
        Some(value) if is_posix_absolute(&value) => PathBuf::from(value),
        _ => home_on(Platform::Linux, var)?.join(fallback),
    };
    Some(base.join(APP))
}

fn documents_dir_on(
    platform: Platform,
    var: &impl Fn(&str) -> Option<OsString>,
    read: &impl Fn(&Path) -> Option<String>,
    windows_known_folder: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(path) = var("MYCODER_DOCUMENTS_DIR") {
        return Some(PathBuf::from(path));
    }
    let home = home_on(platform, var)?;
    match platform {
        Platform::MacOs => Some(home.join("Documents")),
        Platform::Windows => Some(windows_known_folder.unwrap_or_else(|| home.join("Documents"))),
        Platform::Linux => {
            let config = match var("XDG_CONFIG_HOME") {
                Some(value) if is_posix_absolute(&value) => PathBuf::from(value),
                _ => home.join(".config"),
            };
            let configured = read(&config.join("user-dirs.dirs"))
                .and_then(|text| xdg_user_dir(&text, "XDG_DOCUMENTS_DIR", &home));
            Some(configured.unwrap_or_else(|| home.join("Documents")))
        }
    }
}

/// Subtract 1 item from `user-dirs.dirs`. The format is `XDG_DOCUMENTS_DIR="$HOME/\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}"`
/// (The value must be `$HOME/…` or an absolute path. Otherwise, it is invalid according to the xdg-user-dirs specification.)
/// If there are multiple lines with the same key, the last line wins (same as when you source in the shell).
fn xdg_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let value = line.strip_prefix(key)?.trim_start().strip_prefix('=')?;
            let value = value.trim().trim_matches('"');
            if let Some(relative) = value.strip_prefix("$HOME/") {
                // Only `$HOME/` (= home itself) means "not set", so it is not included.
                (!relative.is_empty()).then(|| home.join(relative))
            } else if value.starts_with('/') {
                Some(PathBuf::from(value))
            } else {
                None
            }
        })
        .next_back()
}

fn config_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(root) = mycoder_home_on(var) {
        return Some(root);
    }
    match platform {
        Platform::MacOs => macos_support_dir(APP, var),
        // Roaming (settings should also come with other machines)
        Platform::Windows => windows_base(var, "APPDATA", "AppData/Roaming"),
        Platform::Linux => xdg_dir("XDG_CONFIG_HOME", ".config", var),
    }
}

fn data_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(root) = mycoder_home_on(var) {
        return Some(root);
    }
    match platform {
        Platform::MacOs => macos_support_dir(APP, var),
        // Local (DB and blob can be hundreds of MB; putting it in Roaming will kill logon)
        Platform::Windows => windows_base(var, "LOCALAPPDATA", "AppData/Local"),
        Platform::Linux => xdg_dir("XDG_DATA_HOME", ".local/share", var),
    }
}

fn state_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(root) = mycoder_home_on(var) {
        return Some(root);
    }
    match platform {
        Platform::MacOs => macos_support_dir(APP, var),
        Platform::Windows => windows_base(var, "LOCALAPPDATA", "AppData/Local"),
        Platform::Linux => xdg_dir("XDG_STATE_HOME", ".local/state", var),
    }
}

fn cache_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(root) = mycoder_home_on(var) {
        return Some(root);
    }
    match platform {
        Platform::MacOs => macos_support_dir(APP, var),
        Platform::Windows => windows_base(var, "LOCALAPPDATA", "AppData/Local"),
        Platform::Linux => xdg_dir("XDG_CACHE_HOME", ".cache", var),
    }
}

/// `%APPDATA%` / `%LOCALAPPDATA%` for Windows. If there is no environment variable, it will be set at the default location from home.
fn windows_base(
    var: &impl Fn(&str) -> Option<OsString>,
    variable: &str,
    fallback: &str,
) -> Option<PathBuf> {
    let base = match var(variable) {
        Some(value) => PathBuf::from(value),
        None => home_on(Platform::Windows, var)?.join(fallback),
    };
    Some(base.join(APP))
}

fn shell_path_cache_on(
    platform: Platform,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    match platform {
        // There is no concept of login shell PATH in Windows = there is nothing to cache
        Platform::Windows => None,
        Platform::MacOs => Some(macos_support_dir(APP, var)?.join("shell-path")),
        Platform::Linux => Some(cache_dir_on(platform, var)?.join("shell-path")),
    }
}

fn runtime_socket_on(
    platform: Platform,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if let Some(path) = var("MYCODER_GUI_SOCK") {
        return Some(PathBuf::from(path));
    }
    match platform {
        // Existing path on mac. Do not change (§D8)
        Platform::MacOs => Some(home_on(platform, var)?.join(".mycoder/gui.sock")),
        Platform::Linux => match var("XDG_RUNTIME_DIR") {
            Some(runtime) => Some(PathBuf::from(runtime).join(APP).join("gui.sock")),
            None => Some(home_on(platform, var)?.join(".mycoder/gui.sock")),
        },
        Platform::Windows => {
            // Named pipe. Do not conflict with other users' names, including usernames.
            let user = var("USERNAME")
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "default".to_string());
            let sanitized: String = user
                .chars()
                .map(|character| {
                    if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                        character
                    } else {
                        '_'
                    }
                })
                .collect();
            Some(PathBuf::from(format!(r"\\.\pipe\mycoder-gui-{sanitized}")))
        }
    }
}

// ---------------------------------------------------------------------------
// test
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Pretending to be an environment variable. Subtract from `&[(key, value)]`.
    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |key: &str| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(*value))
        }
    }

    const MAC: &[(&str, &str)] = &[("HOME", "/Users/test")];

    // -----------------------------------------------------------------------
    // macOS — Fixing the current return value so that it does not change a single character (§D8)
    //
    // These also run on Windows/Linux CI**. `#[cfg(target_os = "macos")]`
    // If you turn it off, other platforms can't guarantee that you haven't broken your Mac.
    //
    // Compare with `PathBuf` instead of string: `join` uses the delimiter of the running OS, so
    // Mix like `/Users/test\Library/Application Support` on Windows. `Path`'s
    // Comparison is done on a component-by-component basis, and Windows treats both `/` and `\` as delimiters, so they match.
    // -----------------------------------------------------------------------

    #[test]
    fn macos_config_paths_are_unchanged() {
        let var = env(MAC);
        let support = PathBuf::from("/Users/test/Library/Application Support/mycoder");
        assert_eq!(config_dir_on(Platform::MacOs, &var), Some(support.clone()));
        assert_eq!(data_dir_on(Platform::MacOs, &var), Some(support.clone()));
        assert_eq!(state_dir_on(Platform::MacOs, &var), Some(support.clone()));
        assert_eq!(cache_dir_on(Platform::MacOs, &var), Some(support));
    }

    #[test]
    fn macos_every_file_path_is_unchanged() {
        let var = env(MAC);
        let support = PathBuf::from("/Users/test/Library/Application Support/mycoder");
        // One-to-one correspondence with the path created by the code before replacement
        assert_eq!(
            config_dir_on(Platform::MacOs, &var).map(|dir| dir.join("settings.json")),
            Some(support.join("settings.json")),
            "settings_core.rs:261"
        );
        assert_eq!(
            config_dir_on(Platform::MacOs, &var).map(|dir| dir.join("keymap.json")),
            Some(support.join("keymap.json")),
            "main.rs \u{306e}\u{30e6}\u{30fc}\u{30b6}\u{30fc} keymap"
        );
        assert_eq!(
            data_dir_on(Platform::MacOs, &var).map(|dir| dir.join("mycoder.db")),
            Some(support.join("mycoder.db")),
            "storage.rs:155"
        );
        assert_eq!(
            data_dir_on(Platform::MacOs, &var).map(|dir| dir.join("blobs")),
            Some(support.join("blobs")),
            "storage.rs:161"
        );
        assert_eq!(
            state_dir_on(Platform::MacOs, &var).map(|dir| dir.join("logs")),
            Some(support.join("logs")),
            "logging.rs:27"
        );
        assert_eq!(
            state_dir_on(Platform::MacOs, &var).map(|dir| dir.join("crashes")),
            Some(support.join("crashes")),
            "crash.rs:29"
        );
        assert_eq!(
            shell_path_cache_on(Platform::MacOs, &var),
            Some(support.join("shell-path")),
            "shell_env.rs:50"
        );
    }

    #[test]
    fn macos_control_socket_is_unchanged() {
        let var = env(MAC);
        assert_eq!(
            runtime_socket_on(Platform::MacOs, &var),
            Some(PathBuf::from("/Users/test/.mycoder/gui.sock")),
            "control_ipc.rs:31"
        );
    }

    #[test]
    fn macos_without_home_yields_none() {
        let var = env(&[]);
        assert_eq!(config_dir_on(Platform::MacOs, &var), None);
        assert_eq!(runtime_socket_on(Platform::MacOs, &var), None);
    }

    // -----------------------------------------------------------------------
    // Windows
    // -----------------------------------------------------------------------

    const WINDOWS: &[(&str, &str)] = &[
        ("USERPROFILE", r"C:\Users\test"),
        ("APPDATA", r"C:\Users\test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\test\AppData\Local"),
        ("USERNAME", "test"),
    ];

    /// **Windows paths are compared ignoring delimiters. **
    ///
    /// Expected values for mac can be compared between `PathBuf` (Windows treats both `/` and `\` as delimiters, so
    /// Match in component comparison). **But the reverse is not true** — mac/Linux uses `\`
    /// Since it is treated as **just a character**, `PathBuf::from(r"C:\a\b")` becomes one component,
    /// Does not match `C:\a\b/mycoder` assembled with `join`.
    ///
    /// Actually crashed on CI test-macos on 2026-08-24. ``Expected values for Mac can be verified on Windows.
    /// Even though I had taken into account the following, the **reverse direction was missing**. This crate is trying to prevent
    /// This is a mirror image of a bug (followed by the rules of the running OS), so I'll leave it here as a lesson learned.
    fn assert_windows_path(actual: Option<PathBuf>, expected: &str, note: &str) {
        let actual = actual.expect(note);
        let normalize = |text: &str| text.replace('\\', "/");
        assert_eq!(
            normalize(&actual.to_string_lossy()),
            normalize(expected),
            "{note}"
        );
    }

    #[test]
    fn windows_separates_roaming_and_local() {
        let var = env(WINDOWS);
        assert_windows_path(
            config_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Roaming\mycoder",
            "\u{4eba}\u{304c}\u{7de8}\u{96c6}\u{3059}\u{308b}\u{8a2d}\u{5b9a}\u{306f} Roaming",
        );
        // DBs and blobs can be hundreds of MB. Logon dies when placed in Roaming
        assert_windows_path(
            data_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Local\mycoder",
            "DB \u{3068} blob \u{306f} Local",
        );
        assert_windows_path(
            state_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Local\mycoder",
            "state \u{3082} Local",
        );
    }

    #[test]
    fn windows_never_creates_macos_directories() {
        let var = env(WINDOWS);
        for dir in [
            config_dir_on(Platform::Windows, &var),
            data_dir_on(Platform::Windows, &var),
            state_dir_on(Platform::Windows, &var),
            cache_dir_on(Platform::Windows, &var),
        ] {
            let rendered = dir
                .expect("Windows path cannot be determined")
                .to_string_lossy()
                .into_owned();
            assert!(
                !rendered.contains("Library"),
                "macOS \u{306e}\u{30c7}\u{30a3}\u{30ec}\u{30af}\u{30c8}\u{30ea}\u{540d}\u{304c} Windows \u{306b}\u{6f0f}\u{308c}\u{3066}\u{3044}\u{308b}: {rendered}"
            );
        }
    }

    #[test]
    fn windows_uses_a_named_pipe_not_a_socket_file() {
        let var = env(WINDOWS);
        assert_eq!(
            runtime_socket_on(Platform::Windows, &var),
            Some(PathBuf::from(r"\\.\pipe\mycoder-gui-test"))
        );
    }

    #[test]
    fn windows_pipe_name_sanitizes_domain_user() {
        // If `DOMAIN\user` in the domain environment is left as is, it will become a hierarchy of pipe names
        let var = env(&[("USERPROFILE", r"C:\Users\test"), ("USERNAME", r"CORP\a b")]);
        assert_eq!(
            runtime_socket_on(Platform::Windows, &var),
            Some(PathBuf::from(r"\\.\pipe\mycoder-gui-CORP_a_b"))
        );
    }

    #[test]
    fn windows_has_no_shell_path_cache() {
        let var = env(WINDOWS);
        assert_eq!(
            shell_path_cache_on(Platform::Windows, &var),
            None,
            "Windows \u{306b} login shell PATH \u{306e}\u{6982}\u{5ff5}\u{306f}\u{7121}\u{3044}"
        );
    }

    #[test]
    fn windows_falls_back_to_homedrive_and_homepath() {
        let var = env(&[("HOMEDRIVE", "C:"), ("HOMEPATH", r"\Users\test")]);
        assert_windows_path(
            home_on(Platform::Windows, &var),
            r"C:\Users\test",
            "HOMEDRIVE + HOMEPATH \u{3067}\u{30db}\u{30fc}\u{30e0}\u{304c}\u{7d44}\u{3081}\u{308b}",
        );
        // Can be assembled from home even in an environment without APPDATA
        assert_windows_path(
            config_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Roaming\mycoder",
            "APPDATA \u{4e0d}\u{5728}\u{3067}\u{3082}\u{30db}\u{30fc}\u{30e0}\u{304b}\u{3089}\u{7d44}\u{3081}\u{308b}",
        );
    }

    // -----------------------------------------------------------------------
    // -----------------------------------------------------------------------
    // Documents folder (parent of Chat mode artifacts)
    // -----------------------------------------------------------------------

    fn no_file(_path: &Path) -> Option<String> {
        None
    }

    #[test]
    fn macos_documents_is_the_english_path() {
        assert_eq!(
            documents_dir_on(Platform::MacOs, &env(MAC), &no_file, None),
            Some(PathBuf::from("/Users/test/Documents"))
        );
    }

    /// If a Known Folder redirected to OneDrive is passed, take precedence over `%USERPROFILE%\Documents`.
    #[test]
    fn windows_documents_prefers_the_known_folder() {
        assert_windows_path(
            documents_dir_on(
                Platform::Windows,
                &env(WINDOWS),
                &no_file,
                Some(PathBuf::from(
                    "C:\\Users\\test\\OneDrive\\\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}",
                )),
            ),
            "C:\\Users\\test\\OneDrive\\\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}",
            "Known Folder \u{3092}\u{305d}\u{306e}\u{307e}\u{307e}\u{4f7f}\u{3046}",
        );
        assert_windows_path(
            documents_dir_on(Platform::Windows, &env(WINDOWS), &no_file, None),
            r"C:\Users\test\Documents",
            "\u{5f15}\u{3051}\u{306a}\u{304b}\u{3063}\u{305f}\u{6642}\u{3060}\u{3051}\u{6c7a}\u{3081}\u{6253}\u{3061}\u{306b}\u{5012}\u{3059}",
        );
    }

    #[test]
    fn linux_documents_follows_user_dirs() {
        let var = env(&[("HOME", "/home/test")]);
        let japanese = |path: &Path| {
            (path == Path::new("/home/test/.config/user-dirs.dirs")).then(|| {
                "# comment\nXDG_DESKTOP_DIR=\"$HOME/\u{30c7}\u{30b9}\u{30af}\u{30c8}\u{30c3}\u{30d7}\"\nXDG_DOCUMENTS_DIR=\"$HOME/\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}\"\n"
                    .to_string()
            })
        };
        assert_eq!(
            documents_dir_on(Platform::Linux, &var, &japanese, None),
            Some(PathBuf::from(
                "/home/test/\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}"
            ))
        );
        assert_eq!(
            documents_dir_on(Platform::Linux, &var, &no_file, None),
            Some(PathBuf::from("/home/test/Documents")),
            "user-dirs.dirs \u{304c}\u{7121}\u{3051}\u{308c}\u{3070} ~/Documents"
        );
    }

    #[test]
    fn xdg_user_dir_rejects_values_the_spec_calls_invalid() {
        let home = Path::new("/home/test");
        assert_eq!(
            xdg_user_dir("XDG_DOCUMENTS_DIR=\"/mnt/docs\"", "XDG_DOCUMENTS_DIR", home),
            Some(PathBuf::from("/mnt/docs"))
        );
        // `$HOME/` means "This type is invalid". Relative paths are also invalid.
        assert_eq!(
            xdg_user_dir("XDG_DOCUMENTS_DIR=\"$HOME/\"", "XDG_DOCUMENTS_DIR", home),
            None
        );
        assert_eq!(
            xdg_user_dir("XDG_DOCUMENTS_DIR=\"docs\"", "XDG_DOCUMENTS_DIR", home),
            None
        );
        // Don't be fooled by a prefix match of another key.
        assert_eq!(
            xdg_user_dir("XDG_DOCUMENTS_DIR_OLD=\"/x\"", "XDG_DOCUMENTS_DIR", home),
            None
        );
    }

    /// The document folder does not work if the user's artifact storage = `MYCODER_HOME`. Only dedicated variables work.
    #[test]
    fn documents_ignore_mycoder_home_but_honor_their_own_override() {
        let isolated = env(&[("HOME", "/Users/test"), ("MYCODER_HOME", "/tmp/iso")]);
        assert_eq!(
            documents_dir_on(Platform::MacOs, &isolated, &no_file, None),
            Some(PathBuf::from("/Users/test/Documents"))
        );
        let overridden = env(&[
            ("HOME", "/Users/test"),
            ("MYCODER_DOCUMENTS_DIR", "/tmp/docs"),
        ]);
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            assert_eq!(
                documents_dir_on(platform, &overridden, &no_file, None),
                Some(PathBuf::from("/tmp/docs"))
            );
        }
    }

    // Linux — Regression test for the current bug of “Create Library/Application Support on Linux”
    // -----------------------------------------------------------------------

    #[test]
    fn linux_follows_xdg_and_never_creates_macos_directories() {
        let var = env(&[("HOME", "/home/test")]);
        assert_eq!(
            config_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/home/test/.config/mycoder"))
        );
        assert_eq!(
            data_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/home/test/.local/share/mycoder"))
        );
        assert_eq!(
            state_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/home/test/.local/state/mycoder"))
        );
        assert_eq!(
            cache_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/home/test/.cache/mycoder"))
        );
    }

    #[test]
    fn linux_honors_xdg_variables() {
        let var = env(&[
            ("HOME", "/home/test"),
            ("XDG_CONFIG_HOME", "/custom/config"),
            ("XDG_DATA_HOME", "/custom/data"),
        ]);
        assert_eq!(
            config_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/custom/config/mycoder"))
        );
        assert_eq!(
            data_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/custom/data/mycoder"))
        );
    }

    #[test]
    fn linux_ignores_relative_xdg_variables() {
        // XDG specification: Treat relative paths as unset
        let var = env(&[("HOME", "/home/test"), ("XDG_CONFIG_HOME", "relative/path")]);
        assert_eq!(
            config_dir_on(Platform::Linux, &var),
            Some(PathBuf::from("/home/test/.config/mycoder"))
        );
    }

    #[test]
    fn linux_runtime_socket_prefers_xdg_runtime_dir() {
        let with_runtime = env(&[
            ("HOME", "/home/test"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        assert_eq!(
            runtime_socket_on(Platform::Linux, &with_runtime),
            Some(PathBuf::from("/run/user/1000/mycoder/gui.sock"))
        );
        let without_runtime = env(&[("HOME", "/home/test")]);
        assert_eq!(
            runtime_socket_on(Platform::Linux, &without_runtime),
            Some(PathBuf::from("/home/test/.mycoder/gui.sock"))
        );
    }

    // -----------------------------------------------------------------------
    // MYCODER_HOME (overall replacement port)
    // -----------------------------------------------------------------------

    #[test]
    fn mycoder_home_overrides_every_platform() {
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            let var = env(&[
                ("MYCODER_HOME", "/tmp/mycoder-test"),
                ("HOME", "/Users/test"),
                ("USERPROFILE", r"C:\Users\test"),
            ]);
            let root = PathBuf::from("/tmp/mycoder-test");
            assert_eq!(
                config_dir_on(platform, &var),
                Some(root.clone()),
                "{platform:?}"
            );
            assert_eq!(
                data_dir_on(platform, &var),
                Some(root.clone()),
                "{platform:?}"
            );
            assert_eq!(
                state_dir_on(platform, &var),
                Some(root.clone()),
                "{platform:?}"
            );
            assert_eq!(cache_dir_on(platform, &var), Some(root), "{platform:?}");
        }
    }

    #[test]
    fn mycoder_gui_sock_overrides_every_platform() {
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            let var = env(&[
                ("MYCODER_GUI_SOCK", "/tmp/custom.sock"),
                ("HOME", "/Users/test"),
            ]);
            assert_eq!(
                runtime_socket_on(platform, &var),
                Some(PathBuf::from("/tmp/custom.sock")),
                "{platform:?}"
            );
        }
    }

    #[test]
    fn canonicalize_matches_a_path_built_the_way_git_reports_it() {
        // Make a round trip using the real path (guarantee that it matches the form returned by the external command).
        let temporary = std::env::temp_dir();
        let canonical = canonicalize(&temporary).expect("The temporary directory exists");
        let rendered = canonical.to_string_lossy();
        assert!(
            !rendered.starts_with(r"\\?\"),
            "verbatim \u{30d7}\u{30ec}\u{30d5}\u{30a3}\u{30af}\u{30b9}\u{304c}\u{6b8b}\u{3063}\u{3066}\u{3044}\u{308b}: {rendered}"
        );
        // Paths that differ only in delimiter characters match as Path (= they can be excluded from normalization)
        let with_forward_slashes = PathBuf::from(rendered.replace('\\', "/"));
        assert_eq!(canonical, with_forward_slashes);
    }

    #[test]
    fn platform_current_matches_the_compilation_target() {
        assert_eq!(Platform::current(), Platform::Linux);
    }
}
