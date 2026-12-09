//! crash — panic hook, local crash logs and local bug reports.
//!
//! No telemetry is collected (FEATURES §13). A panic writes a log locally; on the next
//! launch a statusbar chip appears once, and clicking it writes a local Markdown report.
//! Open (pre-fill the environment and log excerpt in the main text) in your browser. Nothing is automatically sent to the internet.
//!
//! Flow: At the beginning of main() [`install_panic_hook`] → `crashes/crash-<unix seconds>-<pid>.log` on panic
//! and write the `pending` marker (also chained to the default hook = stderr display remains the same) → Next startup
//! [`take_pending_crash`] consumes marker → chips → [`write_bug_report`] + [`open_url`].

use anyhow::Context as _;
use std::path::{Path, PathBuf};

/// Maximum size of the log excerpt embedded in a bug report (full log stays on disk).
const EXCERPT_MAX_BYTES: usize = 8000;

/// Number of crash logs to keep (oldest first).
const KEEP_LOGS: usize = 20;

/// Location for crash logs. Decisions are summarized in the `paths` crate (WINDOWS-PORT.md §D1).
/// Replace the test/offscreen verification with `MYCODER_CRASH_DIR` (do not touch the user's real log/solve on the paths side).
pub fn crash_dir() -> Option<PathBuf> {
    paths::crashes_dir()
}

/// Install a panic hook (call at the beginning of main(), before starting GPUI). panic in any thread
/// Write the crash log and `pending` marker and chain to the default hook (displayed on stderr).
pub fn install_panic_hook() {
    let Some(dir) = crash_dir() else {
        return;
    };
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Even if the log cannot be written, the panic processing itself does not stop (the default hook stderr is the last line of defense).
        if let Err(error) = write_crash_log(&dir, info) {
            eprintln!("Unable to write crash log: {error}");
        }
        previous(info);
    }));
}

/// Write one crash log and update the `pending` marker (next startup notification flag).
fn write_crash_log(dir: &Path, info: &std::panic::PanicHookInfo<'_>) -> std::io::Result<()> {
    let unix_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let payload = info
        .payload()
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(payload unknown)".to_string());
    let location = info
        .location()
        .map(|location| location.to_string())
        .unwrap_or_else(|| "(location unknown)".to_string());
    let thread = std::thread::current()
        .name()
        .unwrap_or("(Anonymous thread)")
        .to_string();
    let backtrace = std::backtrace::Backtrace::force_capture();
    let body = format!(
        "mycoder v{version}\nos: {os} {arch}\ntime(unix): {unix_seconds}\nthread: {thread}\nlocation: {location}\npanic: {payload}\n\n{backtrace}\n",
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
    );
    let log_path = append_crash_log(dir, unix_seconds, &body)?;
    std::fs::write(dir.join("pending"), log_path.to_string_lossy().as_bytes())?;
    prune_old_logs(dir);
    Ok(())
}

/// Writes one log as an appendix and returns the path. Reason for not overwriting: double panic at unwindable boundary
/// (1st time = original cause → 2nd time = "panic in a function that cannot unwind") is the same second and same PID
/// So the file names collide, and if you overwrite it the first time = the original cause disappears (it actually disappeared when we investigated v0.1.1).
fn append_crash_log(dir: &Path, unix_seconds: u64, body: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let log_path = dir.join(format!("crash-{unix_seconds}-{}.log", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    file.write_all(body.as_bytes())?;
    Ok(log_path)
}

/// Clean old crash logs (leave only new [`KEEP_LOGS`] books).
fn prune_old_logs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("crash-") && name.ends_with(".log"))
        })
        .collect();
    // File name = crash-<unix seconds>-<pid>.log So name order ≒ time order.
    logs.sort();
    while logs.len() > KEEP_LOGS {
        let _ = std::fs::remove_file(logs.remove(0));
    }
}

/// Returns the log path of the previous crash and consumes the `pending` marker (notification only once).
/// The log itself remains in crashes/ (full text to be pasted to the issue/for later investigation).
pub fn take_pending_crash() -> Option<PathBuf> {
    take_pending_crash_in(&crash_dir()?)
}

fn take_pending_crash_in(dir: &Path) -> Option<PathBuf> {
    let marker = dir.join("pending");
    let recorded = std::fs::read_to_string(&marker).ok()?;
    let _ = std::fs::remove_file(&marker);
    let log_path = PathBuf::from(recorded.trim());
    log_path.exists().then_some(log_path)
}

/// Write a local bug-report Markdown file (environment and log excerpt pre-filled).
/// No external service is contacted; the caller opens the resulting file locally.
pub fn write_bug_report(crash_log: Option<&Path>) -> anyhow::Result<PathBuf> {
    let dir = paths::logs_dir().context("I can't decide where to put the logs.")?;
    write_bug_report_in(&dir, crash_log)
}

/// Testable core of [`write_bug_report`] with an explicit output directory.
pub fn write_bug_report_in(dir: &Path, crash_log: Option<&Path>) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let title = if crash_log.is_some() {
        "Crash report"
    } else {
        "Bug report"
    };
    let mut body = format!("# {title}\n\n## What happened\n\n\n\n## Steps to reproduce\n\n1. \n\n");
    body.push_str(&format!(
        "## Environment\n\n- mycoder v{}\n- {} {}{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        os_version()
            .map(|version| format!(" ({version})"))
            .unwrap_or_default(),
    ));
    if let Some(log_path) = crash_log {
        body.push_str(&format!(
            "\n## Crash log (excerpt from `{}`)\n\n```\n{}\n```\n",
            log_path.display(),
            crash_log_excerpt(log_path),
        ));
    }
    let name = format!(
        "bug-report-{}.md",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    );
    let path = dir.join(name);
    std::fs::write(&path, body)?;
    Ok(path)
}

/// Crash log excerpt (header + backtrace beginning). Cut with [`EXCERPT_MAX_BYTES`] so that it appears in the URL.
fn crash_log_excerpt(log_path: &Path) -> String {
    let Ok(full) = std::fs::read_to_string(log_path) else {
        return "(Unable to read log)".to_string();
    };
    truncate_on_line(&full, EXCERPT_MAX_BYTES)
}

/// Fit each line into `max_bytes` (discard lines that are cut off and add one line to indicate that they were cut).
fn truncate_on_line(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.trim_end().to_string();
    }
    let mut out = String::new();
    for line in text.lines() {
        if out.len() + line.len() + 1 > max_bytes {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("… (truncated)");
    out
}

/// OS version notation (macOS: `sw_vers -productVersion`). If you can't get it, None (quietly).
fn os_version() -> Option<String> {
    if std::env::consts::OS != "macos" {
        return None;
    }
    let output = child_process::command("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!version.is_empty()).then(|| format!("macOS {version}"))
}

/// Open URL in default browser (macOS: `open` / Windows: `rundll32` / Others: `xdg-open`).
///
/// `cmd /C start` is not used on Windows because cmd interprets `&` in the URL.
pub fn open_url(url: &str) -> anyhow::Result<()> {
    let (command, fixed_args): (&str, &[&str]) = ("xdg-open", &[]);
    let status = child_process::command(command)
        .args(fixed_args)
        .arg(url)
        .status()
        .map_err(|error| anyhow::anyhow!("Unable to open browser ({command}): {error}"))?;
    anyhow::ensure!(
        status.success(),
        "Unable to open browser ({command} failed)"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mycoder_crash_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn same_second_same_pid_appends_instead_of_overwriting() {
        // Double panic (original cause → cannot unwind) has the same name for the same second and same PID.
        // The requirement is that the first content remains (if it disappears, the cause cannot be investigated).
        let dir = temp_dir("append");
        let first = append_crash_log(&dir, 100, "panic: original cause\n").unwrap();
        let second = append_crash_log(&dir, 100, "panic: cannot unwind\n").unwrap();
        assert_eq!(
            first, second,
            "Same seconds and same PIDs are listed in the same file"
        );
        let text = std::fs::read_to_string(&first).unwrap();
        assert!(text.contains("original cause"), "The first panic is gone");
        assert!(text.contains("cannot unwind"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_marker_round_trip_consumes_once() {
        let dir = temp_dir("pending");
        let log = dir.join("crash-100-1.log");
        std::fs::write(&log, "mycoder v0.0.0\npanic: test\n").unwrap();
        std::fs::write(dir.join("pending"), log.to_string_lossy().as_bytes()).unwrap();

        // 1st time = log path is taken and marker disappears. The log body remains.
        assert_eq!(take_pending_crash_in(&dir), Some(log.clone()));
        assert!(log.exists());
        // 2nd time = never again (notification only once).
        assert_eq!(take_pending_crash_in(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_marker_pointing_to_missing_log_is_ignored() {
        let dir = temp_dir("missing");
        std::fs::write(dir.join("pending"), "/no/such/crash.log").unwrap();
        assert_eq!(take_pending_crash_in(&dir), None);
        assert!(!dir.join("pending").exists()); // marker is consumed
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_only_newest_logs() {
        let dir = temp_dir("prune");
        for index in 0..(KEEP_LOGS + 5) {
            std::fs::write(dir.join(format!("crash-{index:04}-1.log")), "x").unwrap();
        }
        std::fs::write(dir.join("pending"), "unrelated").unwrap(); // Markers are not subject to cleaning
        prune_old_logs(&dir);
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("crash-"))
            .collect();
        assert_eq!(remaining.len(), KEEP_LOGS);
        assert!(dir.join("pending").exists());
        // The old one (0000-0004) has disappeared.
        assert!(!dir.join("crash-0000-1.log").exists());
        assert!(dir
            .join(format!("crash-{:04}-1.log", KEEP_LOGS + 4))
            .exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bug_report_file_embeds_environment_and_excerpt() {
        let dir = temp_dir("report");
        let log = dir.join("crash-1-1.log");
        std::fs::write(&log, "mycoder v0.1.0\npanic: boom at src/x.rs:1\n").unwrap();

        let report = write_bug_report_in(&dir, Some(&log)).unwrap();
        let text = std::fs::read_to_string(&report).unwrap();
        assert!(text.starts_with("# Crash report\n"));
        assert!(text.contains(&format!("mycoder v{}", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("panic: boom at src/x.rs:1"));
        assert!(text.contains("## Crash log"));

        let plain = write_bug_report_in(&dir, None).unwrap();
        let text = std::fs::read_to_string(plain).unwrap();
        assert!(text.starts_with("# Bug report\n"));
        assert!(!text.contains("## Crash log"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn excerpt_truncates_on_line_boundary() {
        let text = "header\n".repeat(1000);
        let excerpt = truncate_on_line(&text, 100);
        assert!(excerpt.len() <= 100 + "… (truncated)".len());
        assert!(excerpt.ends_with("… (truncated)"));
        // If it fits, leave it as is (drop only the blank line at the end).
        assert_eq!(truncate_on_line("short\n", 100), "short");
    }
}
