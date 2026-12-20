//! Stash listing.

use crate::command::{self, run, stdout_text};
use crate::types::StashEntry;
use anyhow::Result;
use host::Host;
use std::path::Path;

/// `%gd` selector, `%ct` commit time, `%gs` reflog subject.
const STASH_FORMAT: &str = "--format=%gd%x1f%ct%x1f%gs";

pub fn list(host: &dyn Host, dir: &Path) -> Result<Vec<StashEntry>> {
    let output = run(host, dir, &["stash", "list", STASH_FORMAT])?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse(&stdout_text(&output)))
}

pub fn parse(text: &str) -> Vec<StashEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\u{1f}');
            let selector = fields.next().filter(|selector| !selector.is_empty())?;
            let time_unix_secs = fields
                .next()
                .and_then(|time| time.parse().ok())
                .unwrap_or(0);
            let summary = fields.next().unwrap_or_default().to_string();
            Some(StashEntry {
                selector: selector.to_string(),
                summary,
                time_unix_secs,
            })
        })
        .collect()
}

/// Patch of one stash entry (tracked + untracked changes).
pub fn patch(host: &dyn Host, dir: &Path, selector: &str) -> Result<String> {
    anyhow::ensure!(
        selector.starts_with("stash@{") && !selector.starts_with('-'),
        "invalid stash selector"
    );
    let output = run(
        host,
        dir,
        &[
            "stash",
            "show",
            "-p",
            "--include-untracked",
            "--no-color",
            selector,
        ],
    )?;
    command::ensure_success(&output, "git stash show failed")?;
    Ok(stdout_text(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stash_list() {
        let entries = parse("stash@{0}\u{1f}1700000000\u{1f}WIP on main: abc fix\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].selector, "stash@{0}");
        assert_eq!(entries[0].time_unix_secs, 1_700_000_000);
        assert!(entries[0].summary.contains("fix"));
    }
}
