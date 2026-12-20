//! shell_env — Bring in "login shell PATH" to .app launched in Finder/Dock.
//!
//! The GUI startup (Finder / Dock / `open -a`) process inherits the environment from launchd, so the PATH is
//! There are only 4: `/usr/bin:/bin:/usr/sbin:/sbin`. The nvm node added by `.zprofile`/`.zshrc` is also
//! I can't see `~/.local/bin`'s CLI or `~/.cargo/bin`'s rust-analyzer. This creates a child process
//! Works for all stand-up functions:
//! - ACP agent — `claude-agent-acp` is `#!/usr/bin/env node` = **node is required in PATH**.
//!   If you don't have it, you will die instantly with `env: node: No such file or directory`, and "binary exists", so
//!   Appears to be successful at the resolution stage (= freezes while waiting for handshake/inexplicable error)
//! - Resolution of LSP server (rust-analyzer etc.) (`lang::lsp`)
//! - One-shot generation of thread title (`claude -p` / `codex exec`)
//!
//! When started from the terminal, there is already a real environment, so **do nothing** (same style as `logging` =
//! Does not change the behavior of the development flow at all).
//!
//! Get `$SHELL -l -i -c` once. Like nvm, **read only in interactive** initialization is
//!, so `-i` is required (example where `-l` alone does not produce node). Budget for startup time as it takes ~0.5s
//! Cache the result so that it does not consume (~215ms) every time, and from the second time onwards, read it immediately + re-read it behind the scenes.
//!
//! Storage location is determined by `paths` crate (replaced by `MYCODER_SHELL_PATH_CACHE`)
//! Stop the entire function with `MYCODER_NO_SHELL_ENV=1`). **In Windows, the storage area itself is `None`** —
//! There is no concept of PATH for login shell, and the environment variable PATH is inherited to children as is.
//! There is no object to cache (WINDOWS-PORT.md §D1).
//!
//! Only handles PATH. Do not import API keys, etc. — Decision to delegate authentication to each CLI side (DECISIONS)
//! So there is no reason to bring the key into this process.

use std::path::PathBuf;
// The following is only used in the unix route (`$SHELL -l -i -c`). cfg on Windows
// Warning for "unused import" (W2 acceptance condition is warning 0).
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::time::Duration;

/// Default PATH that launchd passes to GUI processes. Matching this = startup without going through a shell.
#[cfg(unix)]
const LAUNCHD_DEFAULT_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Time before giving up on synchronous acquisition. Even if the rc file freezes waiting for input, startup will not be interrupted.
#[cfg(unix)]
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);

/// Delimiter to extract PATH from the output. Even if the rc file displays something (possible since it is `-i`), it will not be mixed.
#[cfg(unix)]
const MARKER: char = '\u{1}';

/// PATH Cache location. Decisions are consolidated in `paths` crate
/// (replaced with `MYCODER_SHELL_PATH_CACHE`).
///
/// **`None`** on Windows. There is no login shell PATH to cache.
pub fn cache_path() -> Option<PathBuf> {
    paths::shell_path_cache()
}

/// If starting from GUI, import the login shell's PATH into this process. Returns the retrieved PATH.
///
/// Call only once at the beginning of main() (before GPUI starts = still essentially a single thread). `set_var` is
/// This must be done **before the window opens** as it may conflict with env reading by other threads.
#[cfg(unix)]
pub fn inherit_login_shell_path() -> Option<String> {
    if std::env::var_os("MYCODER_NO_SHELL_ENV").is_some() {
        return None;
    }
    // If you are starting the terminal (= you have already inherited the real environment), do not touch it.
    if std::env::var("PATH").is_ok_and(|path| path != LAUNCHD_DEFAULT_PATH) {
        return None;
    }
    match read_cache() {
        // After the second time: Reflect the cache immediately, do not wait for startup, and redo it behind the scenes for the next time.
        // Reflects only on this thread (background thread only writes out) = does not create set_var conflict.
        Some(path) => {
            std::env::set_var("PATH", &path);
            // Write to the same place where you read it (even if the environment changes while rereading, it will not be written elsewhere).
            // The test does not run the real login shell (rc file) and does not touch the real cache.
            if let Some(cache) = cache_path().filter(|_| !cfg!(test)) {
                std::thread::spawn(move || {
                    if let Some(fresh) = load_from_login_shell() {
                        write_cache_to(&cache, &fresh);
                    }
                });
            }
            Some(path)
        }
        // Synchronize only for the first time (immediately after installation). If you do not remove it here, the first ACP startup will fail.
        None => {
            let path = load_from_login_shell()?;
            std::env::set_var("PATH", &path);
            if let Some(cache) = cache_path() {
                write_cache_to(&cache, &path);
            }
            Some(path)
        }
    }
}

/// Run the login shell once to get the PATH. If it freezes, give up with [`LOAD_TIMEOUT`]
/// (Leave the child = it will end eventually. Prioritize not stopping the startup).
#[cfg(unix)]
fn load_from_login_shell() -> Option<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        tx.send(run_login_shell()).ok();
    });
    rx.recv_timeout(LOAD_TIMEOUT).ok().flatten()
}

#[cfg(unix)]
fn run_login_shell() -> Option<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let output = child_process::command(&shell)
        .args([
            "-l",
            "-i",
            "-c",
            &format!("printf '{MARKER}%s{MARKER}' \"$PATH\""),
        ])
        // Pass launchd default PATH to child. It is customary to prefix rc to the existing PATH, so
        // If you pass the imported PATH, the same dir will be added every time it starts.
        .env("PATH", LAUNCHD_DEFAULT_PATH)
        .stdin(Stdio::null()) // EOF immediately even if rc is waiting for input
        .stdout(Stdio::piped())
        .stderr(Stdio::null()) // Throw away rc warnings (I only want PATH)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let path = text.split(MARKER).nth(1)?.trim();
    // Don't corrupt the user's PATH with empty or clearly corrupted results.
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(unix)]
fn read_cache() -> Option<String> {
    let path = std::fs::read_to_string(cache_path()?).ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(unix)]
fn write_cache_to(cache: &std::path::Path, path: &str) {
    if let Some(parent) = cache.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    if let Err(error) = std::fs::write(cache, path) {
        eprintln!(
            "Unable to write shell PATH cache (Next time will be synchronous acquisition): {error}"
        );
    }
}

/// Windows does not have a login shell, so PATH is inherited from the parent (Explorer). If the parent has an old PATH
/// If you have it, tools installed before startup will not be visible (issue #69), so the system /
/// Make up for the missing part in the user PATH (do not change the order - `host::refresh_search_path`).
#[cfg(not(unix))]
pub fn inherit_login_shell_path() -> Option<String> {
    if std::env::var_os("MYCODER_NO_SHELL_ENV").is_some() {
        return None;
    }
    host::refresh_search_path()
}

#[cfg(all(test, unix))]
mod tests {
    // Ignored test: live_login_shell_path runs the host login shell ($SHELL + rc files), so it is not
    // hermetic. Opt-in only: cargo test -p workspace --lib shell_env::tests::live_login_shell_path -- --ignored --nocapture
    use super::*;
    use std::sync::Mutex;

    /// These two files rewrite and read back the **process only** environment variable `PATH`. The test harness
    /// Since they run in parallel within the same process, if they are not serialized they will step on each other's values and crash
    /// (Actual problem where `gui_launch_applies_cached_path` was crashing sporadically in CI).
    static PATH_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Even if one side panics and poisons the lock, the other side can continue (only the order is respected).
    fn lock_path_env() -> std::sync::MutexGuard<'static, ()> {
        PATH_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Do nothing on terminal startup (PATH is different from launchd default) = no change in development flow.
    #[test]
    fn shell_launch_is_left_alone() {
        let _guard = lock_path_env();
        let original = std::env::var_os("PATH");
        std::env::set_var("PATH", "/opt/homebrew/bin:/usr/bin:/bin");
        assert_eq!(inherit_login_shell_path(), None);
        assert_eq!(
            std::env::var("PATH").ok().as_deref(),
            Some("/opt/homebrew/bin:/usr/bin:/bin"),
            "\u{30bf}\u{30fc}\u{30df}\u{30ca}\u{30eb}\u{8d77}\u{52d5}\u{306e} PATH \u{306f}\u{66f8}\u{304d}\u{63db}\u{3048}\u{306a}\u{3044}"
        );
        match original {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
    }

    /// If GUI launches (PATH defaults to launchd), cache will be reflected immediately.
    /// Route with cache = fast because it doesn't wake up the shell (doesn't eat up startup time budget).
    #[test]
    fn gui_launch_applies_cached_path() {
        let _guard = lock_path_env();
        let scratch =
            std::env::temp_dir().join(format!("mycoder-shell-env-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("You can make scratch");
        let cache = scratch.join("shell-path");
        std::fs::write(&cache, "/opt/test/bin:/usr/bin:/bin\n").expect("Can write cache");

        let original = std::env::var_os("PATH");
        std::env::set_var("MYCODER_SHELL_PATH_CACHE", &cache);
        std::env::set_var("PATH", LAUNCHD_DEFAULT_PATH);

        let applied = inherit_login_shell_path();
        assert_eq!(applied.as_deref(), Some("/opt/test/bin:/usr/bin:/bin"));
        assert_eq!(
            std::env::var("PATH").ok().as_deref(),
            Some("/opt/test/bin:/usr/bin:/bin"),
            "GUI \u{8d77}\u{52d5}\u{3067}\u{306f}\u{30ad}\u{30e3}\u{30c3}\u{30b7}\u{30e5}\u{3057}\u{305f} PATH \u{304c}\u{30d7}\u{30ed}\u{30bb}\u{30b9}\u{306b}\u{8f09}\u{308b}"
        );

        std::env::remove_var("MYCODER_SHELL_PATH_CACHE");
        match original {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
        std::fs::remove_dir_all(&scratch).ok();
    }

    /// Real process verification: The PATH can be obtained from the login shell and is wider than the launchd default.
    /// `cargo test -p workspace -- --ignored --nocapture live_login_shell_path`
    #[test]
    #[ignore = "\u{30ed}\u{30b0}\u{30a4}\u{30f3}\u{30b7}\u{30a7}\u{30eb}\u{ff08}\u{5b9f}\u{30d7}\u{30ed}\u{30bb}\u{30b9}\u{30fb}~0.5s\u{ff09}\u{304c}\u{8981}\u{308b}"]
    fn live_login_shell_path() {
        let path = run_login_shell().expect("PATH can be obtained from login shell");
        println!("Login shell PATH: {path}");
        assert!(
            path.split(':').count() > LAUNCHD_DEFAULT_PATH.split(':').count(),
            "launchd \u{65e2}\u{5b9a}\u{3088}\u{308a}\u{5e83}\u{3044} PATH \u{304c}\u{53d6}\u{308c}\u{308b}: {path}"
        );
    }
}
