//! Local branch listing.

use crate::command::{run, stdout_text};
use crate::types::{BranchEntry, TagEntry};
use anyhow::Result;
use host::Host;
use std::path::Path;

/// `git for-each-ref` with NUL separated fields, so branch names containing spaces
/// survive: `name\0oid\0upstream\0HEAD`.
const BRANCH_FORMAT: &str =
    "--format=%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)";

pub fn list(host: &dyn Host, dir: &Path) -> Result<Vec<BranchEntry>> {
    let output = run(host, dir, &["for-each-ref", BRANCH_FORMAT, "refs/heads"])?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse(&stdout_text(&output)))
}

pub fn parse(text: &str) -> Vec<BranchEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(4, '\0');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let oid = fields.next().unwrap_or_default();
            let upstream = fields.next().unwrap_or_default();
            let head = fields.next().unwrap_or_default();
            Some(BranchEntry {
                name: name.to_string(),
                oid: oid.to_string(),
                upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                is_head: head.trim() == "*",
            })
        })
        .collect()
}

/// `git for-each-ref refs/tags` with NUL separated fields.
pub fn list_tags(host: &dyn Host, dir: &Path) -> Result<Vec<TagEntry>> {
    let output = run(
        host,
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:short)%00%(objectname)%00%(subject)",
            "refs/tags",
        ],
    )?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse_tags(&stdout_text(&output)))
}

pub fn parse_tags(text: &str) -> Vec<TagEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\0');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let oid = fields.next().unwrap_or_default();
            let message = fields.next().unwrap_or_default();
            Some(TagEntry {
                name: name.to_string(),
                oid: oid.to_string(),
                message: (!message.is_empty()).then(|| message.to_string()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branches_with_spaces_and_upstreams() {
        let branches = parse(
            "feature one\0abc\0origin/main\0*\n\
             fix\0def\0\0 \n",
        );
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0].name, "feature one");
        assert!(branches[0].is_head);
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(!branches[1].is_head);
        assert_eq!(branches[1].upstream, None);
    }

    #[test]
    fn parses_tags() {
        let tags = parse_tags("v1.0\0abc\0release one\nlight\0def\0\n");
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "v1.0");
        assert_eq!(tags[0].message.as_deref(), Some("release one"));
        assert_eq!(tags[1].message, None);
    }
}
