//! State of the ⌘I inline edit overlay (selection + instruction -> diff preview).

use crate::workspace::*;

/// ⌘I inline editing (M12-8). Selection + instruction → rewrite with `claude -p` → in-place diff → accept/reject.
/// The shortest path that does not go through chat (a thread), of the same "pipe to CLI" type as ai_commit_message.
pub(crate) struct InlineEditState {
    /// Instruction input value.
    pub(crate) instruction: String,
    pub(crate) focus: FocusHandle,
    /// What to rewrite (an editor range / terminal command generation).
    pub(crate) target: InlineEditTarget,
    /// Generating (`claude -p` running).
    pub(crate) busy: bool,
    /// Generation result (Some = preview + accept/reject shown).
    pub(crate) proposal: Option<String>,
    /// Generation (discards stale results arriving after Esc).
    pub(crate) generation: u64,
    /// Failure message (e.g. claude is not installed).
    pub(crate) error: Option<String>,
}

/// ⌘I target (M12-8). Gives the same experience in the editor and the terminal.
pub(crate) enum InlineEditTarget {
    /// Rewrites the editor's selection.
    Editor {
        /// Target byte range (the selection when opened; assumed unchanged until apply, guarded by version).
        range: Range<usize>,
        /// Old text of the target.
        old_text: String,
        /// Buffer version when opened (discard on mismatch at apply = the safe side).
        buffer_version: u64,
    },
    /// Natural language → one shell command, inserted into the terminal input line (the user presses Enter to run).
    Terminal,
}

/// ⌘I diff preview lines (file headers removed from the unified diff; the middle is elided when long).
/// Replaces hunk boundaries `@@` with "···" (line numbers are not very meaningful in an in-place preview).
pub(crate) fn inline_edit_diff_lines(
    old_text: &str,
    new_text: &str,
    max_lines: usize,
) -> Vec<String> {
    let Some(diff) = project::unified_diff_texts(old_text, new_text, "inline") else {
        return vec![i18n::t!("inline.no_change").to_string()];
    };
    let lines: Vec<String> = diff
        .lines()
        .filter(|line| !(line.starts_with("---") || line.starts_with("+++")))
        .map(|line| {
            if line.starts_with("@@") {
                "···".to_string()
            } else {
                line.to_string()
            }
        })
        .collect();
    if lines.is_empty() {
        return vec![i18n::t!("inline.no_change").to_string()];
    }
    if lines.len() <= max_lines {
        return lines;
    }
    let head = max_lines / 2;
    let tail = max_lines - head - 1;
    let mut out: Vec<String> = lines[..head].to_vec();
    out.push(format!("··· (+{})", lines.len() - head - tail));
    out.extend_from_slice(&lines[lines.len() - tail..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_edit_diff_lines_marks_changes_and_truncates() {
        // Show changes with +/- (acceptance: contents of "in-place diff display", M12-8).
        let old_text = "fn get() -> u32 {\n    42\n}\n";
        let new_text = "fn get() -> Result<u32, Error> {\n    Ok(42)\n}\n";
        let lines = inline_edit_diff_lines(old_text, new_text, 14);
        assert!(lines
            .iter()
            .any(|line| line.starts_with("-fn get() -> u32")));
        assert!(lines
            .iter()
            .any(|line| line.starts_with("+fn get() -> Result")));
        // Do not show file headers (---/+++). Replace @@ with ···.
        assert!(!lines
            .iter()
            .any(|line| line.starts_with("---") || line.starts_with("+++")));
        assert!(!lines.iter().any(|line| line.starts_with("@@")));

        // Identical text shows "no changes".
        let same = inline_edit_diff_lines("a\n", "a\n", 14);
        assert_eq!(same.len(), 1);

        // Long diffs elide the middle to fit max_lines+? (head + elision line + tail = max_lines).
        let old_long: String = (0..40).map(|i| format!("line{i}\n")).collect();
        let new_long: String = (0..40).map(|i| format!("changed{i}\n")).collect();
        let truncated = inline_edit_diff_lines(&old_long, &new_long, 14);
        assert_eq!(truncated.len(), 14);
        assert!(truncated.iter().any(|line| line.starts_with("··· (+")));
    }
}
