//! Remote listing and management (`git remote`).

use crate::command::{ensure_success, run, stdout_text};
use anyhow::Result;
use host::Host;
use std::path::Path;

/// One configured remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub fetch_url: String,
    /// Different push URL, when configured.
    pub push_url: Option<String>,
}

pub fn list(host: &dyn Host, dir: &Path) -> Result<Vec<RemoteEntry>> {
    let output = run(host, dir, &["remote", "-v"])?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse(&stdout_text(&output)))
}

/// `git remote -v` lines: `origin\turl (fetch)` and `origin\turl (push)`.
pub fn parse(text: &str) -> Vec<RemoteEntry> {
    let mut entries: Vec<RemoteEntry> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(name), Some(url)) = (fields.next(), fields.next()) else {
            continue;
        };
        let kind = fields.next().unwrap_or_default();
        match entries.iter_mut().find(|entry| entry.name == name) {
            Some(entry) => {
                if kind == "(push)" && entry.fetch_url != url {
                    entry.push_url = Some(url.to_string());
                }
            }
            None => entries.push(RemoteEntry {
                name: name.to_string(),
                fetch_url: url.to_string(),
                push_url: None,
            }),
        }
    }
    entries
}

fn valid_name(name: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-'),
        "invalid remote name"
    );
    Ok(())
}

fn valid_url(url: &str) -> Result<()> {
    anyhow::ensure!(
        !url.is_empty() && !url.starts_with('-'),
        "invalid remote URL"
    );
    // The app never allows the `ext::` transport (it runs arbitrary commands).
    anyhow::ensure!(
        !url.starts_with("ext::"),
        "the ext:: transport is not allowed"
    );
    Ok(())
}

fn remote_command(host: &dyn Host, root: &Path, args: &[&str]) -> Result<()> {
    let output = run(host, root, args)?;
    ensure_success(&output, "git remote failed")
}

pub fn add(host: &dyn Host, root: &Path, name: &str, url: &str) -> Result<()> {
    valid_name(name)?;
    valid_url(url)?;
    remote_command(host, root, &["remote", "add", name, url])
}

pub fn remove(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    valid_name(name)?;
    remote_command(host, root, &["remote", "remove", name])
}

pub fn set_url(host: &dyn Host, root: &Path, name: &str, url: &str) -> Result<()> {
    valid_name(name)?;
    valid_url(url)?;
    remote_command(host, root, &["remote", "set-url", name, url])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fetch_and_push_urls() {
        let remotes = parse(
            "origin\tgit@github.com:o/r.git (fetch)\n\
             origin\tgit@github.com:o/r.git (push)\n\
             fork\thttps://github.com/me/r.git (fetch)\n\
             fork\tgit@github.com:me/r.git (push)\n",
        );
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].push_url, None);
        assert_eq!(remotes[1].fetch_url, "https://github.com/me/r.git");
        assert_eq!(
            remotes[1].push_url.as_deref(),
            Some("git@github.com:me/r.git")
        );
    }

    #[test]
    fn validates_names_and_urls() {
        assert!(valid_name("origin").is_ok());
        assert!(valid_name("").is_err());
        assert!(valid_name("-bad").is_err());
        assert!(valid_name("has space").is_err());
        assert!(valid_url("https://example.com/r.git").is_ok());
        assert!(valid_url("").is_err());
        assert!(valid_url("ext::sh -c whoami").is_err());
    }

    #[test]
    fn manages_a_real_remote() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        if !std::process::Command::new("git")
            .current_dir(root)
            .args(["init", "-q"])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
        {
            return; // no git in this environment
        }
        let host = host::LocalHost::shared();
        add(host.as_ref(), root, "origin", "https://example.com/r.git").unwrap();
        let remotes = list(host.as_ref(), root).unwrap();
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0].fetch_url, "https://example.com/r.git");

        set_url(host.as_ref(), root, "origin", "git@example.com:r.git").unwrap();
        assert_eq!(
            list(host.as_ref(), root).unwrap()[0].fetch_url,
            "git@example.com:r.git"
        );

        remove(host.as_ref(), root, "origin").unwrap();
        assert!(list(host.as_ref(), root).unwrap().is_empty());
    }
}
