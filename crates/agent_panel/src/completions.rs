use super::*;

/// Candidate ordering shared by the ＋context picker and `@` mentions.
///
/// Delegate to the same `ui::rank_items` as ⌘P (filename as label, folder as detail, so you
/// can find by path even if the name does not match). The point is not to maintain two homegrown fuzzy implementations.
pub(crate) fn file_candidates(
    files: &[SharedString],
    query: &str,
    limit: usize,
) -> Vec<SharedString> {
    let items: Vec<PickerItem> = files
        .iter()
        .enumerate()
        .map(|(id, path)| {
            let (name, directory) = split_file_label(path);
            PickerItem::new(id, name)
                .with_detail(directory)
                .with_match_detail()
        })
        .collect();
    rank_items(query, &items)
        .into_iter()
        .take(limit)
        .filter_map(|id| files.get(id).cloned())
        .collect()
}

/// Composer `@` mention completion (built like `/` completion, 2026-09-30).
#[derive(Default)]
pub(crate) struct MentionCompletion {
    /// The partially typed `@word` (byte position of `@`, word). Candidates are refetched only when it changes (so blinking notifications do not
    /// rescan 2000 entries).
    pub(crate) word: Option<(usize, String)>,
    /// Candidates (the same list as `context_files` filtered by [`file_candidates`]).
    pub(crate) candidates: Vec<SharedString>,
    pub(crate) selected: usize,
    /// Position of an `@` dismissed with Esc. Do not reopen while typing the word for that `@`.
    pub(crate) dismissed_at: Option<usize>,
}

impl MentionCompletion {
    /// Whether the candidate window is open (i.e. keys are intercepted).
    pub(crate) fn open(&self) -> bool {
        self.word
            .as_ref()
            .is_some_and(|(start, _)| self.dismissed_at != Some(*start))
            && !self.candidates.is_empty()
    }
}

/// Maximum number of candidates shown for `@` completion.
pub(crate) const MENTION_POPUP_ROWS: usize = 8;

/// If the text just before the caret is a partially typed `@word`, return `(@ byte position, word)`.
///
/// - The word contains no whitespace, and right after the caret is end-of-line or whitespace (moving the caret back into a completed word does not open it)
/// - Before `@` is start-of-line, whitespace, or a non-ASCII character (it opens right after Japanese text too; insert a space on confirm).
///   Do not open for email addresses like `a@b`
/// - Also read full-width `＠ｆｌｅ` typed with a Japanese IME (return the word normalized to half-width)
pub(crate) fn mention_query_at(before: &str, after: &str) -> Option<(usize, String)> {
    if after.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    let (start, sign) = before
        .char_indices()
        .rev()
        .find(|(_, c)| matches!(c, '@' | '＠') || c.is_whitespace())?;
    if sign.is_whitespace() {
        return None;
    }
    let opens = before[..start]
        .chars()
        .next_back()
        .is_none_or(|c| c.is_whitespace() || !c.is_ascii());
    let word = before[start + sign.len_utf8()..]
        .chars()
        .map(half_width)
        .collect();
    opens.then_some((start, word))
}

/// Convert full-width ASCII symbols (U+FF01–U+FF5E) to half-width, so `＠ｆｌｅ` typed with a Japanese IME matches filenames.
pub(crate) fn half_width(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

/// Spelling that makes Claude Code **read an attachment/@mention as a file**. Claude Code picks up either `@"…"` or
/// `@…` up to whitespace (shrunk back to the last alphanumeric). Paths with spaces or not ending in an alphanumeric
/// (`café`, `(3)`) are cut off early and not attached unless quoted (measured with the bundled claude on 2026-09-30).
/// Paths containing `"` cannot be quoted, so leave them as-is (the agent sees the path in the text and reads it itself).
pub(crate) fn mention_token(path: &str) -> String {
    let cut_short = path.chars().any(char::is_whitespace)
        || !path
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    if cut_short && !path.contains('"') {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// String that replaces `@word` when a candidate is confirmed. Claude Code treats `@` as a reference only when preceded by start-of-line, whitespace, or `。、？！`,
/// so insert one space right after Japanese text. Also append a space at the end to close the word
/// (otherwise the caret stays at the end of the word and the candidates open again).
pub(crate) fn mention_insertion(before: Option<char>, path: &str) -> String {
    let gap = before.is_some_and(|c| !c.is_whitespace() && !matches!(c, '。' | '、' | '？' | '！'));
    format!("{}{} ", if gap { " " } else { "" }, mention_token(path))
}

/// One candidate row: the filename and its location (project-relative folder).
pub(crate) fn split_file_label(path: &str) -> (SharedString, SharedString) {
    match path.rsplit_once('/') {
        Some((directory, name)) => (
            SharedString::from(name.to_string()),
            SharedString::from(directory.to_string()),
        ),
        None => (
            SharedString::from(path.to_string()),
            SharedString::default(),
        ),
    }
}

/// Whether the prompt is an agent slash command (starts with `/name` where name contains no `/`).
/// A request starting with a path like `look at /Users/me/a.rs` is not a slash command (send it with attachments and context).
pub(crate) fn is_slash_command(prompt: &str) -> bool {
    let Some(rest) = prompt.strip_prefix('/') else {
        return false;
    };
    let name = rest.split_whitespace().next().unwrap_or("");
    !name.is_empty() && !name.contains('/')
}

/// State of composer `/` completion (O2). Re-read via [`slash_input`] whenever the composer text changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum SlashInput {
    /// Not eligible for completion (line does not start with `/`, multiple lines, or IME composing).
    #[default]
    Inactive,
    /// Typing a command name (after `/`, before whitespace). Value is the filter word.
    Query(String),
    /// Typed through `/name ` with the argument still empty. Value is the command name (show the argument hint).
    AwaitingArgs(String),
}

/// State of composer `/` completion. The candidates themselves are filtered from the thread's list on each render (not stored).
#[derive(Default)]
pub(crate) struct SlashCompletion {
    pub(crate) input: SlashInput,
    /// Selected candidate (index in the filtered list). Reset to the first when the filter changes.
    pub(crate) selected: usize,
    /// Dismissed with Esc. Do not reopen until the leading `/` is removed.
    pub(crate) dismissed: bool,
}

/// Keys intercepted while completion (`/` command or `@` mention) is open (copied from the composer's Editor
/// actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionKey {
    Up,
    Down,
    /// Enter / Tab: insert the selected candidate.
    Accept,
    /// Esc: close.
    Dismiss,
}

/// Maximum number of rows shown for `/` completion (the window scrolls to keep the selection visible).
pub(crate) const SLASH_POPUP_ROWS: usize = 8;

/// Read the `/` completion state from the composer's first line. `single_line` = the body has only one line,
/// `composing` = IME composition is active (do not open during composition, so Enter is not stolen).
pub(crate) fn slash_input(first_line: &str, single_line: bool, composing: bool) -> SlashInput {
    if composing || !single_line {
        return SlashInput::Inactive;
    }
    let Some(rest) = first_line.strip_prefix('/') else {
        return SlashInput::Inactive;
    };
    match rest.find(char::is_whitespace) {
        None => SlashInput::Query(rest.to_string()),
        Some(end) => {
            let (name, args) = rest.split_at(end);
            if !name.is_empty() && args.trim().is_empty() {
                SlashInput::AwaitingArgs(name.to_string())
            } else {
                SlashInput::Inactive
            }
        }
    }
}

/// Filter and sort `/` completion candidates (returns indices into `commands`). Highest fuzzy-match score
/// (`ui::fuzzy_score`, the same scoring as ⌘P) first, ties in the agent's advertised order.
pub(crate) fn slash_matches(commands: &[acp_client::SlashCommand], query: &str) -> Vec<usize> {
    let mut scored: Vec<(usize, i32)> = commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| {
            ui::fuzzy_score(query, &command.name).map(|score| (index, score))
        })
        .collect();
    // Stable sort: ties keep their original order.
    scored.sort_by_key(|left| std::cmp::Reverse(left.1));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// String inserted into the composer when a candidate is chosen. Append a space so the argument can be typed next.
/// Codex skills (`$name`) are invoked via `$name` in the body, so do not prepend `/`.
pub(crate) fn slash_insertion(name: &str) -> String {
    if name.starts_with('$') {
        format!("{name} ")
    } else {
        format!("/{name} ")
    }
}
