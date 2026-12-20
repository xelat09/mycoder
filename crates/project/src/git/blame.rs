//! Line blame and date formatting.

use super::command::{git_repo_root_on, run_git};
use host::Host;
use std::path::Path;

/// One line from [`blame_line_on`]. The UI i18ns the "uncommitted" wording
/// (this crate doesn't know i18n, by dependency-direction discipline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlameLine {
    /// A line not yet belonging to any commit.
    Uncommitted,
    /// Composed text: "author, YYYY-MM-DD • summary".
    Commit(String),
}

/// Blame for one line (author, date, summary; M11-11). `line` is 1-based.
/// An approximation with shifted lines for a dirty buffer (HEAD-based). Failure returns None (don't display).
pub fn blame_line_on(host: &dyn Host, file: &Path, line: u32) -> Option<BlameLine> {
    let dir = file.parent()?;
    let repo = git_repo_root_on(host, dir)?;
    let file_arg = file.to_string_lossy().to_string();
    let range = format!("{line},{line}");
    let output = run_git(
        host,
        &repo,
        [
            "blame",
            "--porcelain",
            "-L",
            range.as_str(),
            "--",
            file_arg.as_str(),
        ],
    )
    .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    if text.starts_with("0000000") {
        return Some(BlameLine::Uncommitted);
    }
    let mut author = None;
    let mut time = None;
    let mut summary = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("author ") {
            author = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("author-time ") {
            time = value.parse::<i64>().ok();
        } else if let Some(value) = line.strip_prefix("summary ") {
            summary = Some(value.to_string());
        }
    }
    let (author, summary) = (author?, summary?);
    let date = time.map(format_unix_date).unwrap_or_default();
    Some(BlameLine::Commit(format!("{author}, {date} • {summary}")))
}

/// Unix seconds → "YYYY-MM-DD" (dependency-free civil conversion; Howard Hinnant's algorithm).
fn format_unix_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests;
