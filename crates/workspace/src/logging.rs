//! logging — redirects stdout/stderr to a log file when launched from Finder/Dock (M13 release prep).
//!
//! This app's runtime logs use eprintln!/println!. Visible when launched from a terminal, but
//! a .app launched from Finder/Dock has stderr going to /dev/null, leaving nothing for the user to attach
//! when a non-panicking failure occurs (SSH connection failure, ACP handshake failure, etc.).
//! So **only when the output destination is /dev/null**, use dup2 to redirect it to a log file.
//! tty (terminal launch) and pipes (capturing MYCODER_* probes, MCP stdio) pass through untouched
//! = no change at all to development flows or protocol channels. If we later switch to tracing etc.,
//! that stays inside this layer (there is a single call at the top of main()).
//!
//! The location is decided by the `paths` crate (WINDOWS-PORT.md §D1). On mac:
//! `~/Library/Application Support/mycoder/logs/`, on Windows `%LOCALAPPDATA%\mycoder\logs\`,
//! and on Linux `$XDG_STATE_HOME/mycoder/logs/`. Filenames are `mycoder-<unix seconds>-<pid>.log`
//! (override with `MYCODER_LOG_DIR`; same scheme as crash.rs's crashes/; keep only the 20 newest).

use std::path::PathBuf;

/// Number of log files to keep (same policy as KEEP_LOGS in crash.rs).
#[cfg(unix)]
const KEEP_LOGS: usize = 20;

/// Log directory. Location resolution is centralized in the `paths` crate.
/// Tests and offscreen verification override it via `MYCODER_LOG_DIR` (resolved by paths).
///
/// **Returns a real path on every platform**. It used to return `None` under `cfg(not(unix))`,
/// so on Windows even the log location could not be determined.
pub fn log_dir() -> Option<PathBuf> {
    paths::logs_dir()
}

/// Redirects stdout/stderr to the log only when launched from Finder/Dock (stderr goes to /dev/null).
/// Call at the very start of main() (before the panic hook) so crash backtraces also
/// land in the same log. Returns the log path when a redirect was installed.
#[cfg(unix)]
pub fn redirect_output_for_gui_launch() -> Option<PathBuf> {
    if std::env::var_os("MYCODER_NO_LOG_REDIRECT").is_some() {
        return None;
    }
    // Do nothing if someone (tty / pipe / file) is watching stderr.
    if !fd_points_to_dev_null(libc::STDERR_FILENO) {
        return None;
    }
    let dir = log_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let unix_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("mycoder-{unix_seconds}-{}.log", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let raw_fd = std::os::fd::AsRawFd::as_raw_fd(&file);
    // stdout can be a protocol channel (e.g. MCP), so only redirect when it is /dev/null.
    unsafe {
        libc::dup2(raw_fd, libc::STDERR_FILENO);
        if fd_points_to_dev_null(libc::STDOUT_FILENO) {
            libc::dup2(raw_fd, libc::STDOUT_FILENO);
        }
    }
    drop(file); // dup2 is done, so the original fd can be closed
    eprintln!(
        "mycoder v{} ({} {}) — GUI launch log started",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    prune_old_logs(&dir);
    Some(path)
}

/// Whether an fd's destination is /dev/null (i.e. output is discarded). ttys are excluded via isatty.
#[cfg(unix)]
fn fd_points_to_dev_null(fd: libc::c_int) -> bool {
    unsafe {
        if libc::isatty(fd) == 1 {
            return false;
        }
        let mut fd_stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if libc::fstat(fd, fd_stat.as_mut_ptr()) != 0 {
            return false;
        }
        let fd_stat = fd_stat.assume_init();
        // Pipes / regular files have a reader = leave them alone. /dev/null is a character device.
        if (fd_stat.st_mode & libc::S_IFMT) != libc::S_IFCHR {
            return false;
        }
        let mut null_stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if libc::stat(c"/dev/null".as_ptr(), null_stat.as_mut_ptr()) != 0 {
            return false;
        }
        fd_stat.st_rdev == null_stat.assume_init().st_rdev
    }
}

/// Keep only the newest KEEP_LOGS files. `mycoder-<unix seconds>-<pid>.log` has a 10-digit unix timestamp, so
/// lexicographic order = chronological order (same policy as crash.rs's prune; do not touch other names).
#[cfg(unix)]
fn prune_old_logs(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("mycoder-") && name.ends_with(".log"))
        })
        .collect();
    if logs.len() <= KEEP_LOGS {
        return;
    }
    logs.sort();
    let excess = logs.len() - KEEP_LOGS;
    for path in logs.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Windows has a different stdio situation (the GUI subsystem has no stderr at all).
/// No-op until a dedicated implementation is added during the port.
#[cfg(not(unix))]
pub fn redirect_output_for_gui_launch() -> Option<PathBuf> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_newest_logs_and_ignores_other_files() {
        let dir = std::env::temp_dir().join(format!("mycoder-log-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for index in 0..(KEEP_LOGS + 5) {
            let path = dir.join(format!("mycoder-{:010}-1.log", 1_700_000_000 + index));
            std::fs::write(&path, "x").unwrap();
        }
        let other = dir.join("notes.txt");
        std::fs::write(&other, "x").unwrap();
        prune_old_logs(&dir);
        let remaining = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".log"))
            .count();
        assert_eq!(remaining, KEEP_LOGS);
        assert!(other.exists(), "Does not delete unrelated files");
        assert!(
            !dir.join(format!("mycoder-{:010}-1.log", 1_700_000_000))
                .exists(),
            "The oldest is deleted"
        );
        assert!(
            dir.join(format!(
                "mycoder-{:010}-1.log",
                1_700_000_000 + KEEP_LOGS + 4
            ))
            .exists(),
            "The newest is kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dev_null_detection_distinguishes_captured_output() {
        // During tests stderr is a tty or a pipe (captured by cargo) = "someone is watching".
        assert!(!fd_points_to_dev_null(libc::STDERR_FILENO));
        // An fd actually opened on /dev/null can be detected.
        let null = std::fs::File::open("/dev/null").unwrap();
        assert!(fd_points_to_dev_null(std::os::fd::AsRawFd::as_raw_fd(
            &null
        )));
    }
}
