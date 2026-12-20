//! Line blame (`git blame --line-porcelain`).

use crate::command::{self, run, stdout_text};
use crate::types::BlameLine;
use anyhow::Result;
use host::Host;
use std::path::Path;

/// Annotate every line of `path` with the commit that last touched it.
pub fn read(host: &dyn Host, root: &Path, path: &Path) -> Result<Vec<BlameLine>> {
    let path = path.to_string_lossy();
    let output = run(
        host,
        root,
        &[
            "--no-optional-locks",
            "blame",
            "--line-porcelain",
            "--",
            path.as_ref(),
        ],
    )?;
    command::ensure_success(&output, "git blame failed")?;
    Ok(parse(&stdout_text(&output)))
}

/// Parse porcelain output. The first line of each group is
/// `<40-hex oid> <orig line> <final line> [<count>]`, headers follow, and the
/// content is a tab-prefixed line.
pub fn parse(text: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut current: Option<(String, usize, String, i64)> = None;
    for line in text.lines() {
        if let Some((oid, final_line)) = group_header(line) {
            current = Some((oid.to_string(), final_line, String::new(), 0));
        } else if let Some(content) = line.strip_prefix('\t') {
            if let Some((oid, line_number, author, time)) = current.take() {
                lines.push(BlameLine {
                    line: line_number,
                    short: oid.chars().take(8).collect(),
                    oid,
                    author,
                    time_unix_secs: time,
                    text: content.to_string(),
                });
            }
        } else if let Some(author) = line.strip_prefix("author ") {
            if let Some(current) = current.as_mut() {
                current.2 = author.to_string();
            }
        } else if let Some(time) = line.strip_prefix("author-time ") {
            if let Some(current) = current.as_mut() {
                current.3 = time.trim().parse().unwrap_or(0);
            }
        }
    }
    lines
}

fn group_header(line: &str) -> Option<(&str, usize)> {
    let bytes = line.as_bytes();
    if bytes.len() < 42 || !bytes[..40].iter().all(u8::is_ascii_hexdigit) || bytes[40] != b' ' {
        return None;
    }
    let mut parts = line.split(' ');
    let oid = parts.next()?;
    let _orig = parts.next()?;
    let final_line = parts.next()?.parse().ok()?;
    Some((oid, final_line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_groups() {
        let text = "\
0123456789abcdef0123456789abcdef01234567 1 1 1
author Ada
author-mail <ada@example.com>
author-time 1700000000
author-tz +0000
summary initial
filename a.txt
\tfn main() {}
fedcba9876543210fedcba9876543210fedcba98 2 2 1
author Bob
author-time 1700000100
summary later
filename a.txt
\tlet x = 1;
";
        let lines = parse(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].line, 1);
        assert_eq!(lines[0].short, "01234567");
        assert_eq!(lines[0].author, "Ada");
        assert_eq!(lines[0].time_unix_secs, 1_700_000_000);
        assert_eq!(lines[0].text, "fn main() {}");
        assert_eq!(lines[1].author, "Bob");
        assert_eq!(lines[1].text, "let x = 1;");
    }
}
