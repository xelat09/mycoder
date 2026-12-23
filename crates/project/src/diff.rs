//! Text diffs: gutter hunks, unified diff bodies and hunk patches.

use crate::git::command::run_git;
use anyhow::{Context as _, Result};
use host::{Host, LocalHost};
use std::ffi::OsStr;
use std::ops::Range;
use std::path::Path;

/// Kind of one gutter-diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkKind {
    Added,
    Modified,
    Removed,
}

/// One gutter-diff hunk. `new_range` is the **line range in the current buffer** (0-based, half-open) = key for gutter rendering.
/// For `Removed`, `new_range` is empty (`n..n`) = draw a deletion marker at the boundary of line n.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_range: Range<u32>,
    pub new_range: Range<u32>,
    pub kind: HunkKind,
}

/// HEAD version of `file` (absolute path). Using `HEAD:./<name>` (cwd-relative) works correctly in subdirectories.
/// `None` if absent from HEAD (new/untracked) or outside a repo.
fn head_blob_on(host: &dyn Host, dir: &Path, name: &OsStr) -> Option<String> {
    blob_at_on(host, dir, "HEAD", Path::new(name))
}

/// Text of `dir/<relative>` at `rev` (`git show <rev>:./<relative>`, cwd-relative).
/// `None` if absent at that rev, outside a repo, or if `rev` looks like an option (starts with `-`).
fn blob_at_on(host: &dyn Host, dir: &Path, rev: &str, relative: &Path) -> Option<String> {
    let bytes = git_core::diff::file_at(host, dir, rev, relative).ok()??;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Line diff of HEAD version vs current text for `file` (absolute path). Empty if there's no HEAD
/// (new/untracked files are shown via tree/tab colors, so keep the gutter quiet).
pub fn buffer_diff(file: &Path, current: &str) -> Vec<DiffHunk> {
    buffer_diff_on(&LocalHost, file, current)
}

pub fn buffer_diff_on(host: &dyn Host, file: &Path, current: &str) -> Vec<DiffHunk> {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Vec::new();
    };
    match head_blob_on(host, dir, name) {
        Some(head) => diff_hunks(&head, current),
        None => Vec::new(),
    }
}

/// Line diff of HEAD text vs current text (imara-diff, Histogram). Pure function for tests.
pub fn diff_hunks(head_text: &str, current: &str) -> Vec<DiffHunk> {
    use imara_diff::{Algorithm, Diff, InternedInput};
    // Normalize CRLF to LF (otherwise every line looks Modified just from newline differences).
    let head = normalize_newlines(head_text);
    let current = normalize_newlines(current);
    // `&str` tokenizes into lines that keep their terminator.
    let input = InternedInput::new(head.as_str(), current.as_str());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    // Move sliders and merge adjacent changes (Git-style placement); this is what imara-diff
    // recommends whenever a human sees the result.
    diff.postprocess_lines(&input);
    diff.hunks()
        .map(|hunk| DiffHunk {
            kind: if hunk.after.is_empty() {
                HunkKind::Removed
            } else if hunk.before.is_empty() {
                HunkKind::Added
            } else {
                HunkKind::Modified
            },
            old_range: hunk.before,
            new_range: hunk.after,
        })
        .collect()
}

fn normalize_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// HEAD file content (text). None if absent (new files, etc.). For M11 diff tabs / hunk operations.
pub fn head_text_on(host: &dyn Host, file: &Path) -> Option<String> {
    let (dir, name) = (file.parent()?, file.file_name()?);
    head_blob_on(host, dir, name)
}

/// Text of `file` (absolute path) at `rev` (like `git show <rev>:<path>`). If absent at that rev,
/// outside a repo, or unreadable, return `None`. Even if parent folders were deleted, read from the nearest surviving ancestor
/// (so we can show a diff for a deleted file).
pub fn rev_text_on(host: &dyn Host, file: &Path, rev: &str) -> Option<String> {
    let mut anchor = file.parent()?;
    while !host.metadata(anchor).is_ok_and(|metadata| metadata.is_dir) {
        anchor = anchor.parent()?;
    }
    let relative = file.strip_prefix(anchor).ok()?;
    blob_at_on(host, anchor, rev, relative)
}

/// Comparison target for the diff tab (left side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffBase {
    /// HEAD (source-control panel rows, diff of the open file).
    Head,
    /// Any commit. Fleet Tasks compare against the commit when the worktree was cut (`TaskSpace.base_oid`),
    /// so changes already committed by the agent also show up.
    Commit(String),
}

impl DiffBase {
    /// Rev passed to git.
    pub fn rev(&self) -> &str {
        match self {
            DiffBase::Head => "HEAD",
            DiffBase::Commit(oid) => oid,
        }
    }

    /// Comparison target shown in headings and tab titles (`HEAD` / short SHA).
    pub fn label(&self) -> String {
        match self {
            DiffBase::Head => "HEAD".to_string(),
            DiffBase::Commit(oid) => oid.chars().take(7).collect(),
        }
    }
}

/// Result of comparing one file against base and the working tree (or buffer) — the source of the diff tab's contents.
/// The body is a unified diff starting at the `@@` line. The UI adds the header lines (`---` / `+++`) in its own words
/// (this crate doesn't know i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiff {
    /// Present in both but with different contents.
    Modified(String),
    /// Absent from base, present now (all lines added).
    Added(String),
    /// Present in base, gone from the working tree (all lines deleted).
    Deleted(String),
    /// Same as base (newline-style differences count as same).
    Unchanged,
    /// Present in neither base nor the working tree.
    Missing,
}

/// Compare `file` against its `base` version. `current` is the current content; `None` means "gone from the working tree".
pub fn diff_file_on(
    host: &dyn Host,
    file: &Path,
    base: &DiffBase,
    current: Option<&str>,
) -> FileDiff {
    match (rev_text_on(host, file, base.rev()), current) {
        (None, None) => FileDiff::Missing,
        (Some(old), None) => FileDiff::Deleted(unified_diff_body(&old, "").unwrap_or_default()),
        (None, Some(new)) => FileDiff::Added(unified_diff_body("", new).unwrap_or_default()),
        (Some(old), Some(new)) => match unified_diff_body(&old, new) {
            Some(body) => FileDiff::Modified(body),
            None => FileDiff::Unchanged,
        },
    }
}

/// Body of a unified diff between two texts (`@@` hunks, no header lines). None if there's no diff.
/// Newline-style differences (CRLF / LF) alone don't count as a diff.
pub fn unified_diff_body(old_text: &str, new_text: &str) -> Option<String> {
    use imara_diff::{Algorithm, BasicLineDiffPrinter, Diff, InternedInput, UnifiedDiffConfig};
    if old_text == new_text {
        return None;
    }
    let old_normalized = normalize_newlines(old_text);
    let new_normalized = normalize_newlines(new_text);
    let input = InternedInput::new(old_normalized.as_str(), new_normalized.as_str());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let body = diff
        .unified_diff(
            &BasicLineDiffPrinter(&input.interner),
            UnifiedDiffConfig::default(),
            &input,
        )
        .to_string();
    (!body.is_empty()).then_some(body)
}

/// Unified diff between arbitrary texts (the agent approval card's "Open in Editor", M12-6).
/// None if there's no diff.
pub fn unified_diff_texts(old_text: &str, new_text: &str, name: &str) -> Option<String> {
    let body = unified_diff_body(old_text, new_text)?;
    Some(format!(
        "--- a/{name} (current)\n+++ b/{name} (proposed)\n{body}"
    ))
}

/// Build a unified diff between arbitrary texts with explicit headers (`---` / `+++` lines)
/// (for `mycodercli --diff <a> <b>` comparing two files). None if there's no diff.
pub fn unified_diff_labeled(
    old_text: &str,
    new_text: &str,
    old_label: &str,
    new_label: &str,
) -> Option<String> {
    let body = unified_diff_body(old_text, new_text)?;
    Some(format!("--- {old_label}\n+++ {new_label}\n{body}"))
}

/// Unified diff for one hunk (the form fed to `git apply --cached`, M11-10 hunk staging).
/// Write paths relative to the repository root.
pub fn hunk_patch_text(
    relative_path: &str,
    head_lines: &[&str],
    current_lines: &[&str],
    hunk: &DiffHunk,
) -> String {
    let old_start = hunk.old_range.start as usize;
    let old_len = hunk.old_range.len();
    let new_start = hunk.new_range.start as usize;
    let new_len = hunk.new_range.len();
    let mut body = String::new();
    for line in head_lines.iter().skip(old_start).take(old_len) {
        body.push('-');
        body.push_str(line);
        body.push('\n');
    }
    for line in current_lines.iter().skip(new_start).take(new_len) {
        body.push('+');
        body.push_str(line);
        body.push('\n');
    }
    format!(
        "--- a/{relative_path}\n+++ b/{relative_path}\n@@ -{},{} +{},{} @@\n{body}",
        old_start + 1,
        old_len,
        new_start + 1,
        new_len,
    )
}

/// Apply a patch to the index (per-hunk staging, M11-10). The patch goes via a temp file (host-agnostic).
pub fn apply_patch_to_index_on(host: &dyn Host, repo_root: &Path, patch: &str) -> Result<()> {
    let temp = repo_root.join(".git/mycoder-hunk.patch");
    host.write_file(&temp, patch.as_bytes(), host::WriteCondition::Any)
        .context("failed to write the patch")?;
    let temp_arg = temp.to_string_lossy().to_string();
    let result = run_git(
        host,
        repo_root,
        ["apply", "--cached", "--unidiff-zero", temp_arg.as_str()],
    );
    // Remove the temp file regardless of success (remove_file only works locally; ignore failures).
    let _ = std::fs::remove_file(&temp);
    result.map(|_| ()).context("git apply --cached failed")
}

#[cfg(test)]
mod tests;
