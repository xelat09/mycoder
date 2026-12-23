//! The single place that decides where mycoder keeps files: config, data, state, cache,
//! logs, sockets and the user's Documents folder.
//!
//! Zero dependencies. In the layer structure of ARCHITECTURE §1 it sits on the bottom layer
//! next to `i18n` / `theme_core`.
//!
//! ## Why this crate exists
//!
//! `~/Library/Application Support/mycoder/...` used to be assembled in nine files that read
//! `HOME` directly, in nineteen places. On Linux that is a bug in itself: it creates a macOS
//! directory name. Centralizing the decision here fixes Linux and is what makes a Windows
//! port possible.
//!
//! ## Golden rule: the macOS return value must not change by a single character
//!
//! Existing users' settings, DB and thread history live at those paths, so moving them would
//! be an accident. Every macOS path is pinned by a unit test.
//!
//! ## Testability
//!
//! The branch points are the `*_on` functions, which take `Platform` and an environment
//! lookup so tests can generate macOS paths on Windows and Linux CI. A
//! `#[cfg(target_os = "macos")]` test would verify nothing elsewhere, and a Windows-port
//! change could silently break mac; shared code keeps that check mechanical.
//!
//! ## Replacement ports
//!
//! `MYCODER_HOME` replaces config/data/state/cache from the root, which is how tests and
//! isolated runs avoid real user data; the compatibility variables (`MYCODER_LOG_DIR` /
//! `MYCODER_CRASH_DIR` / `MYCODER_SHELL_PATH_CACHE` / `MYCODER_GUI_SOCK`) still work. The
//! documents folder ([`documents_dir`]) is deliberately not covered by `MYCODER_HOME`: it is
//! the user's storage, not app state; isolate it with `MYCODER_DOCUMENTS_DIR`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The app directory name. This is also the end of `Library/Application Support/mycoder` on macOS.
const APP: &str = "mycoder";

/// Which OS's path conventions to follow.
///
/// This is not `target_os`: other Unixes (BSD) follow XDG and are treated as Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    /// The platform you are running on.
    pub fn current() -> Platform {
        // Linux is the only platform mycoder ships; the other branches exist so the path
        // rules can be tested here and so a Windows port has them ready.
        Platform::Linux
    }
}

/// Read the real environment variables. Tests replace this with a lookup of their own.
fn real_var(key: &str) -> Option<OsString> {
    std::env::var_os(key).or_else(|| {
        // Backward compatibility: scripts written for the previous brand still set
        // NECODER_* variables. The new name always wins when both are present.
        let suffix = key.strip_prefix("MYCODER_")?;
        std::env::var_os(format!("NECODER_{suffix}"))
    })
}

// Public API: the only functions the rest of the workspace calls.

/// Home directory.
///
/// `HOME` on macOS/Linux. On Windows: `USERPROFILE`, then `HOMEDRIVE` + `HOMEPATH`, then
/// `HOME` (set by Git Bash / MSYS).
pub fn home_dir() -> Option<PathBuf> {
    home_on(Platform::current(), &real_var)
}

/// Where people edit things (settings.json / keymap.json / themes).
///
/// Windows uses Roaming because a domain profile syncs it, so settings follow the user.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_on(Platform::current(), &real_var)
}

/// Where the machine reads and writes (mycoder.db / blobs).
///
/// Windows uses Local because a Roaming DB and blobs of several hundred MB kill logon when
/// the profile is synced. The Windows etiquette is: settings edited by humans go to
/// Roaming, settings written by machines go to Local.
pub fn data_dir() -> Option<PathBuf> {
    data_dir_on(Platform::current(), &real_var)
}

/// Place for state (logs / crashes). Local on Windows, same as data.
pub fn state_dir() -> Option<PathBuf> {
    state_dir_on(Platform::current(), &real_var)
}

/// Location for cache that can be discarded.
pub fn cache_dir() -> Option<PathBuf> {
    cache_dir_on(Platform::current(), &real_var)
}

/// Control IPC endpoint.
///
/// - macOS: `~/.mycoder/gui.sock` (short enough for `SUN_LEN`, about 104 bytes).
/// - Linux: `$XDG_RUNTIME_DIR/mycoder/gui.sock`, or `~/.mycoder/gui.sock` without
///   `XDG_RUNTIME_DIR`.
/// - Windows: the named pipe `\\.\pipe\mycoder-gui-<user>`, not TCP loopback: a port can
///   collide, which would break the one path that must be protected.
///
/// `MYCODER_GUI_SOCK` overrides every platform.
pub fn runtime_socket() -> Option<PathBuf> {
    runtime_socket_on(Platform::current(), &real_var)
}

/// Whether this is the "mycoder Dev.app" verification bundle (`MYCODER_DEV_BUNDLE` in its
/// LSEnvironment, set by `scripts/bundle-mac.sh release dev`).
///
/// It runs side by side with a regular install, dividing state via `MYCODER_HOME` so it
/// touches nothing shared; a release .app drops that LSEnvironment and shares data again.
pub fn is_dev_bundle() -> bool {
    real_var("MYCODER_DEV_BUNDLE").is_some()
}

/// The user's **Documents folder**, parent of Chat mode artifacts (`docs/CHAT.md` §2.2).
///
/// - macOS: `~/Documents` (Finder displays "Document", the path stays English).
/// - Linux: `XDG_DOCUMENTS_DIR` from `user-dirs.dirs` (a Japanese desktop points it at
///   `~/documents`), otherwise `~/Documents`.
/// - Windows: the caller passes the Known Folder (`FOLDERID_Documents`), because OneDrive
///   backup redirects it and `%USERPROFILE%\Documents` is only the fallback. This crate has
///   zero dependencies and cannot call Win32 itself.
///
/// `MYCODER_DOCUMENTS_DIR` replaces it (for tests and isolated runs); `MYCODER_HOME` does
/// not apply.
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

/// Where mycoder installs its own tools (Settings "Installation"): `node/` from the
/// official Node.js distribution and `npm/` (agent CLIs installed with
/// `npm install -g --prefix`). `host` appends it to PATH at startup, so tools already
/// installed on the machine still win over the bundled ones.
pub fn toolchain_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("toolchain"))
}

/// ACP public registry cache file. `MYCODER_ACP_REGISTRY_CACHE` replaces it (for tests).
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

/// Log storage. `MYCODER_LOG_DIR` replaces it (compatible).
pub fn logs_dir() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_LOG_DIR") {
        return Some(PathBuf::from(path));
    }
    Some(state_dir()?.join("logs"))
}

/// Location for crash logs. `MYCODER_CRASH_DIR` replaces it (compatible).
pub fn crashes_dir() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_CRASH_DIR") {
        return Some(PathBuf::from(path));
    }
    Some(state_dir()?.join("crashes"))
}

/// Cache of the login-shell PATH. `MYCODER_SHELL_PATH_CACHE` replaces it (compatible).
///
/// **`None` on Windows**: there is no login-shell PATH concept, the environment's PATH is
/// inherited by child processes as-is, so there is nothing to cache.
pub fn shell_path_cache() -> Option<PathBuf> {
    if let Some(path) = real_var("MYCODER_SHELL_PATH_CACHE") {
        return Some(PathBuf::from(path));
    }
    shell_path_cache_on(Platform::current(), &real_var)
}

/// The canonical form of an existing path, for comparisons.
///
/// This is `std::fs::canonicalize` on purpose: normalizing the Windows verbatim prefix
/// (`\\?\C:\…`) here once caused real trouble in git status (2026-08-22), and mycoder is
/// Linux-only now. Go through this function so future normalization has one insertion point.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// Version that returns the original path as is if [`canonicalize`] fails (for places that handle non-existent paths).
pub fn canonicalize_or_keep(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// ---------------------------------------------------------------------------
// Internal: Platform and the environment lookup are arguments so tests can drive
// every branch on every OS.
// ---------------------------------------------------------------------------

/// `MYCODER_HOME` (total replacement port). If set, all config/data/state/cache live here.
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
                // push, not Path::join: HOMEPATH starts with `\`, and join follows the
                // running OS, which would not be Windows when the tests run on Linux.
                joined.push(path);
                Some(PathBuf::from(joined))
            })
            // This may be the only option if started via Git Bash / MSYS.
            .or_else(|| var("HOME").map(PathBuf::from)),
    }
}

/// macOS application-support directory. The string is part of the golden rule: do not
/// change it.
fn macos_support_dir(app: &str, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    Some(
        home_on(Platform::MacOs, var)?
            .join("Library/Application Support")
            .join(app),
    )
}

/// The value of an XDG variable, or `None` when it is unset or relative (the XDG spec
/// says a relative value counts as unset).
fn xdg_path(variable: &str, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // Do not use Path::is_absolute: it follows the running OS, so `/custom/config` would
    // count as relative when the Linux branch is tested on Windows (hit on 2026-08-22).
    // Paths here are always interpreted in the style of the target Platform.
    var(variable)
        .filter(|value| value.to_string_lossy().starts_with('/'))
        .map(PathBuf::from)
}

/// XDG directory: `$<variable>` when set and absolute, otherwise `~/<fallback>`.
fn xdg_dir(
    variable: &str,
    fallback: &str,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let base = xdg_path(variable, var)
        .or_else(|| home_on(Platform::Linux, var).map(|home| home.join(fallback)))?;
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
            let config = xdg_path("XDG_CONFIG_HOME", var).unwrap_or_else(|| home.join(".config"));
            let configured = read(&config.join("user-dirs.dirs"))
                .and_then(|text| xdg_user_dir(&text, "XDG_DOCUMENTS_DIR", &home));
            Some(configured.unwrap_or_else(|| home.join("Documents")))
        }
    }
}

/// Pick one entry out of `user-dirs.dirs`, whose lines look like
/// `XDG_DOCUMENTS_DIR="$HOME/Documents"`.
///
/// The value must be `$HOME/…` or an absolute path; anything else is invalid per the
/// xdg-user-dirs specification. For repeated keys the last line wins, as it would when a
/// shell sources the file.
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

/// Base directory for one kind of per-user file: `MYCODER_HOME` when set, otherwise the
/// platform convention. `windows` and `xdg` are the (variable, fallback) pairs for each OS.
fn base_dir_on(
    platform: Platform,
    var: &impl Fn(&str) -> Option<OsString>,
    windows: (&str, &str),
    xdg: (&str, &str),
) -> Option<PathBuf> {
    if let Some(root) = mycoder_home_on(var) {
        return Some(root);
    }
    match platform {
        Platform::MacOs => macos_support_dir(APP, var),
        Platform::Windows => windows_base(var, windows.0, windows.1),
        Platform::Linux => xdg_dir(xdg.0, xdg.1, var),
    }
}

fn config_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // Roaming: settings should follow the user to other machines.
    base_dir_on(
        platform,
        var,
        ("APPDATA", "AppData/Roaming"),
        ("XDG_CONFIG_HOME", ".config"),
    )
}

fn data_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // Local: the DB and blobs can be hundreds of MB, and Roaming would kill logon.
    base_dir_on(
        platform,
        var,
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_DATA_HOME", ".local/share"),
    )
}

fn state_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    base_dir_on(
        platform,
        var,
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_STATE_HOME", ".local/state"),
    )
}

fn cache_dir_on(platform: Platform, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    base_dir_on(
        platform,
        var,
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_CACHE_HOME", ".cache"),
    )
}

/// `%APPDATA%` / `%LOCALAPPDATA%` on Windows, falling back to the default location under
/// home when the variable is missing.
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
        // Existing path on mac. Do not change it.
        Platform::MacOs => Some(home_on(platform, var)?.join(".mycoder/gui.sock")),
        Platform::Linux => match var("XDG_RUNTIME_DIR") {
            Some(runtime) => Some(PathBuf::from(runtime).join(APP).join("gui.sock")),
            None => Some(home_on(platform, var)?.join(".mycoder/gui.sock")),
        },
        Platform::Windows => {
            // Named pipe, with the user in the name so two accounts never collide.
            let user = var("USERNAME")
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "default".to_string());
            // A pipe name is one path component: `DOMAIN\user` would read as a hierarchy.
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
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// An environment lookup over a fixed table of `(key, value)` pairs.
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
    // macOS: the current return values are pinned so they cannot change by a single
    // character (the golden rule). These run on Windows/Linux CI too: a
    // `#[cfg(target_os = "macos")]` test would verify the mac expectations nowhere else.
    //
    // Compare PathBufs, not strings: `join` uses the running OS's delimiter, so on
    // Windows this mixes `/Users/test\Library/...`. Comparison is component-wise, and
    // Windows treats both `/` and `\` as separators, so both sides still match.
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
        // One-to-one correspondence with the paths the code created before this crate.
        assert_eq!(
            config_dir_on(Platform::MacOs, &var).map(|dir| dir.join("settings.json")),
            Some(support.join("settings.json"))
        );
        assert_eq!(
            config_dir_on(Platform::MacOs, &var).map(|dir| dir.join("keymap.json")),
            Some(support.join("keymap.json"))
        );
        assert_eq!(
            data_dir_on(Platform::MacOs, &var).map(|dir| dir.join("mycoder.db")),
            Some(support.join("mycoder.db"))
        );
        assert_eq!(
            data_dir_on(Platform::MacOs, &var).map(|dir| dir.join("blobs")),
            Some(support.join("blobs"))
        );
        assert_eq!(
            state_dir_on(Platform::MacOs, &var).map(|dir| dir.join("logs")),
            Some(support.join("logs"))
        );
        assert_eq!(
            state_dir_on(Platform::MacOs, &var).map(|dir| dir.join("crashes")),
            Some(support.join("crashes"))
        );
        assert_eq!(
            shell_path_cache_on(Platform::MacOs, &var),
            Some(support.join("shell-path"))
        );
    }

    #[test]
    fn macos_control_socket_is_unchanged() {
        let var = env(MAC);
        assert_eq!(
            runtime_socket_on(Platform::MacOs, &var),
            Some(PathBuf::from("/Users/test/.mycoder/gui.sock"))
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

    /// Compare Windows paths while ignoring the delimiter.
    ///
    /// mac expectations can be compared as `PathBuf` on any OS because Windows treats both
    /// `/` and `\` as separators. The reverse is not true: mac/Linux treats `\` as an
    /// ordinary character, so `PathBuf::from(r"C:\a\b")` is one component and never matches
    /// `C:\a\b/mycoder` assembled with `join`. This broke test-macos on CI on 2026-08-24.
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
            "human-edited settings go to Roaming",
        );
        // DBs and blobs can be hundreds of MB. Logon dies when placed in Roaming
        assert_windows_path(
            data_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Local\mycoder",
            "the DB and blobs go to Local",
        );
        assert_windows_path(
            state_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Local\mycoder",
            "state is Local too",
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
                .expect("a Windows path is always determined")
                .to_string_lossy()
                .into_owned();
            assert!(
                !rendered.contains("Library"),
                "a macOS directory name leaked into a Windows path: {rendered}"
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
        // Left as-is, a domain `DOMAIN\user` would become a hierarchy of pipe names.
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
            "Windows has no login-shell PATH"
        );
    }

    #[test]
    fn windows_falls_back_to_homedrive_and_homepath() {
        let var = env(&[("HOMEDRIVE", "C:"), ("HOMEPATH", r"\Users\test")]);
        assert_windows_path(
            home_on(Platform::Windows, &var),
            r"C:\Users\test",
            "HOMEDRIVE + HOMEPATH builds the home directory",
        );
        // The directory can be assembled from home even without APPDATA
        assert_windows_path(
            config_dir_on(Platform::Windows, &var),
            r"C:\Users\test\AppData\Roaming\mycoder",
            "the directory is built from home without APPDATA",
        );
    }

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

    /// A Known Folder redirected to OneDrive wins over `%USERPROFILE%\Documents`.
    #[test]
    fn windows_documents_prefers_the_known_folder() {
        assert_windows_path(
            documents_dir_on(
                Platform::Windows,
                &env(WINDOWS),
                &no_file,
                Some(PathBuf::from(r"C:\Users\test\OneDrive\Documents")),
            ),
            r"C:\Users\test\OneDrive\Documents",
            "the Known Folder is used as-is",
        );
        assert_windows_path(
            documents_dir_on(Platform::Windows, &env(WINDOWS), &no_file, None),
            r"C:\Users\test\Documents",
            "the default is used only when it is missing",
        );
    }

    #[test]
    fn linux_documents_follows_user_dirs() {
        let var = env(&[("HOME", "/home/test")]);
        let user_dirs = |path: &Path| {
            (path == Path::new("/home/test/.config/user-dirs.dirs")).then(|| {
                "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOCUMENTS_DIR=\"$HOME/Docs\"\n"
                    .to_string()
            })
        };
        assert_eq!(
            documents_dir_on(Platform::Linux, &var, &user_dirs, None),
            Some(PathBuf::from("/home/test/Docs"))
        );
        assert_eq!(
            documents_dir_on(Platform::Linux, &var, &no_file, None),
            Some(PathBuf::from("/home/test/Documents")),
            "without user-dirs.dirs it falls back to ~/Documents"
        );
    }

    #[test]
    fn xdg_user_dir_rejects_values_the_spec_calls_invalid() {
        let home = Path::new("/home/test");
        assert_eq!(
            xdg_user_dir("XDG_DOCUMENTS_DIR=\"/mnt/docs\"", "XDG_DOCUMENTS_DIR", home),
            Some(PathBuf::from("/mnt/docs"))
        );
        // `$HOME/` alone means "unset"; relative paths are invalid too.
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

    /// `MYCODER_HOME` does not move the documents folder; only its own variable does.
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

    // -----------------------------------------------------------------------
    // Linux: regression test for the old bug that created a macOS directory on Linux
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
        // XDG spec: a relative path counts as unset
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
    // MYCODER_HOME (total replacement port)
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
        // Round-trip a real path to prove it matches the form external commands report.
        let temporary = std::env::temp_dir();
        let canonical = canonicalize(&temporary).expect("the temporary directory exists");
        let rendered = canonical.to_string_lossy();
        assert!(
            !rendered.starts_with(r"\\?\"),
            "the Windows verbatim prefix is still there: {rendered}"
        );
        // Paths that differ only in delimiter characters compare equal, so no
        // normalization is needed.
        let with_forward_slashes = PathBuf::from(rendered.replace('\\', "/"));
        assert_eq!(canonical, with_forward_slashes);
    }

    #[test]
    fn platform_current_matches_the_compilation_target() {
        assert_eq!(Platform::current(), Platform::Linux);
    }
}
