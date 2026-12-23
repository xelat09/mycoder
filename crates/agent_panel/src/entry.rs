use super::*;

/// One transcript entry (following the VSCode Claude Code extension's transcript).
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Entry {
    /// A user utterance (bg2 box, left edge in the thread color).
    User(SharedString),
    /// A mycoder notice (an utterance written and sent by mycoder rather than a human, `auto_prompt.rs`). It reaches the agent
    /// as a user turn, but is stored separately from human utterances and drawn as a gray card.
    AutoPrompt(auto_prompt::AutoPrompt),
    /// Thinking (always expanded, italic).
    Thinking(SharedString),
    /// A step (⏺ tool name + args → ⎿ result). Edit carries a before/after diff; Bash and others carry output.
    Step {
        /// The ACP correlation ID (used to apply output/diffs later via `ToolCallUpdate`). None for restored/demo entries.
        id: Option<SharedString>,
        tool: SharedString,
        args: SharedString,
        result: Option<SharedString>,
        /// Line count before `result` was rounded (the original size shown in the collapsed summary; 0 with no result).
        /// Recounting from the rounded text would make the collapsed summary report a smaller number than reality.
        result_lines: usize,
        /// Before/after of a file edit (Edit tools; empty means no diff shown).
        diffs: Vec<PermissionDiff>,
        /// For a subagent step, the `id` of the parent (Task / Agent tool) Step (O17).
        /// In the transcript it is collapsed under the parent (its own row is not drawn). Only when the parent is in the transcript
        /// is it attached (otherwise it is shown as a normal step). Restored steps have no id, so it is not attached.
        parent: Option<SharedString>,
    },
    /// The agent's body text (conclusion, etc.).
    Agent(SharedString),
    /// A checkpoint (post-turn Keep/Undo card, M12-2). The pre-change content from just before approval is stored in a blob.
    Checkpoint { id: i64, label: SharedString },
    /// A conversation-boundary notice (O15): "the previous N entries are omitted" (at the head of replayed history) or "continuing in
    /// a new session". It is not conversation body text, so it is excluded from full-text search, handoff preambles, and digests.
    Notice(SharedString),
    /// A shell command run by the human via a leading `!` in the composer (`! <command>` → `⎿ output`, #37, `shell.rs`).
    /// Not a model turn. Its result is attached to the next prompt.
    Shell(Box<shell::ShellRun>),
    /// A question the agent asked (ACP Elicitation). Interactive while it waits ([`question::PendingElicitation`]
    /// holds the live half on the thread), a compact record afterwards — the conversation keeps what was
    /// asked and how it ended.
    Question(QuestionRecord),
}

/// A resolved (or crashed mid-answer) question as the transcript keeps it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct QuestionRecord {
    /// The question text (`CreateElicitationRequest.message`).
    pub(crate) message: SharedString,
    /// Labels of the chosen answers (option titles when known, otherwise the typed text).
    #[serde(default)]
    pub(crate) answer: Vec<SharedString>,
    /// How it ended; `None` while it still waits (a crash mid-question restores it as waiting).
    #[serde(default)]
    pub(crate) outcome: Option<QuestionOutcome>,
}

/// How a question ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum QuestionOutcome {
    /// The human answered; `answer` carries the labels.
    Answered,
    /// The human declined (Esc, the Decline button, closing the thread).
    Declined,
    /// The turn ended or the session failed while the question waited.
    Cancelled,
}

impl QuestionRecord {
    /// DB content of the `question` role. JSON, so fields can grow without old rows going unreadable.
    pub(crate) fn stored_content(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.message.to_string())
    }

    /// Restore from a `question` turn row. `None` = unreadable (caller falls back to raw prose).
    pub(crate) fn from_stored(content: &str) -> Option<Self> {
        serde_json::from_str(content).ok()
    }
}

impl Entry {
    /// The `(role, content)` row this entry persists as (M12-1). `content` is plain text except
    /// where a variant says otherwise (shell, question).
    pub(crate) fn stored_turn(&self) -> (&'static str, String) {
        match self {
            Entry::User(text) => ("user", text.to_string()),
            Entry::AutoPrompt(auto) => (auto_prompt::AUTO_PROMPT_ROLE, auto.wire()),
            Entry::Thinking(text) => ("thinking", text.to_string()),
            Entry::Step { tool, .. } => ("step", tool.to_string()),
            Entry::Agent(text) => ("agent", text.to_string()),
            Entry::Checkpoint { id, label } => ("checkpoint", format!("{id}\t{label}")),
            Entry::Notice(text) => ("notice", text.to_string()),
            Entry::Shell(run) => ("shell", run.stored_content()),
            Entry::Question(record) => ("question", record.stored_content()),
        }
    }
}

/// Show marks on the message rail (O17) only when there are at least this many user utterances (fewer are fine in the list).
pub(crate) const MESSAGE_RAIL_MIN_PROMPTS: usize = 3;

/// One mark on the message rail (one user utterance).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RailMark {
    /// Index of the transcript entry (clicking moves here).
    pub(crate) entry: usize,
    /// Position from the top of the rail (0..=1, divided by entry order; heights are not measured, so approximate).
    pub(crate) position: f32,
    /// The instruction currently being read (the one under the viewport top, i.e. the preceding utterance).
    pub(crate) current: bool,
}

/// Marks on the message rail (O17). Empty when there are fewer than [`MESSAGE_RAIL_MIN_PROMPTS`] user utterances.
pub(crate) fn message_rail_marks(entries: &[Entry], top_item: usize) -> Vec<RailMark> {
    let prompts: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| matches!(entry, Entry::User(_)))
        .map(|(index, _)| index)
        .collect();
    if prompts.len() < MESSAGE_RAIL_MIN_PROMPTS {
        return Vec::new();
    }
    let last = entries.len().saturating_sub(1).max(1) as f32;
    let current = prompts
        .iter()
        .rev()
        .find(|entry| **entry <= top_item)
        .copied();
    prompts
        .into_iter()
        .map(|entry| RailMark {
            entry,
            position: entry as f32 / last,
            current: Some(entry) == current,
        })
        .collect()
}

/// Return the nearest user utterance before the current viewport top.
/// Directly below the transcript the order matches `Entry`, so the returned index can be passed straight to `ScrollHandle`.
pub(crate) fn previous_user_entry_index(entries: &[Entry], top_item: usize) -> Option<usize> {
    entries
        .iter()
        .take(top_item.min(entries.len()))
        .rposition(|entry| matches!(entry, Entry::User(_)))
}

/// A human utterance shown in the transcript. When images are attached, append names as `▦ a.png · b.png`.
pub(crate) fn user_entry_text(prompt: &str, image_paths: &[SharedString]) -> SharedString {
    if image_paths.is_empty() {
        return SharedString::from(prompt.to_string());
    }
    let names: Vec<String> = image_paths
        .iter()
        .map(|path| context_chip_label(path.as_ref()).to_string())
        .collect();
    SharedString::from(format!("{prompt}\n\n▦ {}", names.join(" · ")))
}

/// Whether the Step with `id` is in the transcript (used to find a subagent step's parent, O17).
pub(crate) fn has_step(entries: &[Entry], id: &str) -> bool {
    entries
        .iter()
        .rev()
        .any(|entry| matches!(entry, Entry::Step { id: Some(step), .. } if step.as_ref() == id))
}

/// Indices of subagent steps directly under the Step at `parent_index` (`parent_id`), in arrival order.
pub(crate) fn subagent_step_indices(
    entries: &[Entry],
    parent_index: usize,
    parent_id: &str,
) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .skip(parent_index + 1)
        .filter(|(_, entry)| {
            matches!(entry, Entry::Step { parent: Some(parent), .. } if parent.as_ref() == parent_id)
        })
        .map(|(index, _)| index)
        .collect()
}

/// Indices of the parents of subagent step `entry`, nearest first (including grandparents when nested). Regular steps, or
/// empty when no parent is found. The last element is the Step drawn as a transcript row.
pub(crate) fn subagent_ancestry(entries: &[Entry], entry: usize) -> Vec<usize> {
    let mut ancestors = Vec::new();
    let mut current = entry;
    while let Some(Entry::Step {
        parent: Some(parent),
        ..
    }) = entries.get(current)
    {
        let Some(parent_index) = entries[..current].iter().rposition(
            |candidate| matches!(candidate, Entry::Step { id: Some(id), .. } if id == parent),
        ) else {
            break;
        };
        ancestors.push(parent_index);
        current = parent_index;
    }
    ancestors
}

/// Build a Step entry from `ToolCallInfo` (start). args = main path / result = output / diffs = diffs.
pub(crate) fn build_step_entry(info: ToolCallInfo) -> Entry {
    let mut tool = info.title.unwrap_or_default();
    let mut args = info.locations.first().cloned().unwrap_or_default();
    if let Some(compact) = compact_shell_heredoc(&tool) {
        tool = compact.label();
        args = compact.into_content();
    }
    let capped = info.output.map(|output| cap_output(&output));
    let result_lines = capped.as_ref().map(|(_, lines)| *lines).unwrap_or(0);
    Entry::Step {
        id: (!info.id.is_empty()).then(|| SharedString::from(info.id)),
        tool: SharedString::from(tool),
        args: SharedString::from(args),
        result: capped.map(|(text, _)| SharedString::from(text)),
        result_lines,
        diffs: info.diffs,
        parent: info.parent.map(SharedString::from),
    }
}

/// Result of flattening a command with a heredoc into "one-line heading + expandable body".
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CompactHeredoc {
    /// `cat > path <<'EOF'` — shown as a file write (body = the content written).
    Write {
        path: String,
        append: bool,
        content: String,
    },
    /// Everything else (`python3 - <<'PY'` etc.) — the command run becomes the heading, body = the script piped in.
    Script { command: String, content: String },
}

impl CompactHeredoc {
    /// The line shown in the Step heading.
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Write { path, append, .. } => {
                let key = if *append {
                    "agent.file_append"
                } else {
                    "agent.file_write"
                };
                i18n::t!(key, "path" => path.as_str())
            }
            Self::Script { command, .. } => command.clone(),
        }
    }

    /// Heredoc body routed to the Step's expandable area.
    pub(crate) fn into_content(self) -> String {
        match self {
            Self::Write { content, .. } | Self::Script { content, .. } => content,
        }
    }
}

/// Flatten a heredoc-bearing command that Claude Code puts in a Bash tool's title into a one-line heading.
///
/// `cd …; cat > path <<'EOF'\n<full file>\nEOF` is shown as a file write, and
/// a **piped-to-stdin execution** like `python3 - <<'PY'\n<script>\nPY` is shown as the command that ran.
/// Neither **loses visibility of what was executed** — only the heredoc body is flattened, and it moves to the Step's expandable area
/// (opened with `▸`). Without this, the full script would take over the transcript heading (reported 2026-09-11).
pub(crate) fn compact_shell_heredoc(title: &str) -> Option<CompactHeredoc> {
    let command = title.trim();
    let command = command
        .strip_prefix("Bash(")
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(command);
    let mut lines = command.lines();
    let first_line = lines.next()?.trim();
    let heredoc_at = first_line.rfind("<<")?;
    let marker = first_line[heredoc_at + 2..]
        .split_whitespace()
        .next()?
        .trim_matches(['\'', '"']);
    if marker.is_empty() {
        return None;
    }
    let command_before_heredoc = first_line[..heredoc_at].trim_end();
    if command_before_heredoc.is_empty() {
        return None;
    }

    // The body continues until a line containing only the marker (same terminator rule as a shell heredoc).
    // Without a terminator, do not treat it as a heredoc, i.e. do not flatten.
    let rest: Vec<&str> = lines.collect();
    let end = rest.iter().position(|line| line.trim() == marker)?;
    let content = rest[..end].join("\n");
    let trailing = rest[end + 1..].join("\n");
    let trailing = trailing.trim_end();

    // Only a `cat > path` with no following command is shown as a file write. With a following command,
    // a "write path" heading would omit what was executed, so show the command instead.
    if trailing.is_empty() {
        if let Some((path, append)) = heredoc_write_target(command_before_heredoc) {
            return Some(CompactHeredoc::Write {
                path,
                append,
                content,
            });
        }
    }
    let label = if trailing.is_empty() {
        command_before_heredoc.to_string()
    } else {
        format!("{command_before_heredoc}\n{trailing}")
    };
    Some(CompactHeredoc::Script {
        command: label,
        content,
    })
}

/// If the text before the heredoc is `cat > path` / `cat >> path` (optionally prefixed by `cd …;`), return its destination and whether it appends.
pub(crate) fn heredoc_write_target(command_before_heredoc: &str) -> Option<(String, bool)> {
    let cat_command = command_before_heredoc
        .rsplit(';')
        .next()
        .unwrap_or(command_before_heredoc)
        .trim();
    if !cat_command.starts_with("cat ") {
        return None;
    }
    let redirect_at = cat_command.rfind('>')?;
    let append = redirect_at > 0 && cat_command.as_bytes()[redirect_at - 1] == b'>';
    let target = cat_command[redirect_at + 1..]
        .trim()
        .trim_matches(['\'', '"']);
    if target.is_empty() {
        return None;
    }
    Some((target.to_string(), append))
}

/// Infer a language for output without an explicit language hint from an ACP tool's location/path.
/// Handles both locations with line/column like `src/lib.rs:42:7` and quoted arguments.
pub(crate) fn infer_language_from_tool_argument(value: &str) -> Option<lang::LanguageId> {
    fn candidate(value: &str) -> Option<lang::LanguageId> {
        let mut value = value.trim_matches(|character: char| {
            character.is_whitespace()
                || matches!(
                    character,
                    '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | ','
                )
        });
        while let Some((path, suffix)) = value.rsplit_once(':') {
            if !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
                value = path;
            } else {
                break;
            }
        }
        lang::language_for_path(Path::new(value))
    }

    candidate(value).or_else(|| value.split_whitespace().find_map(candidate))
}

/// Round tool output for the transcript (prioritize the tail, up to 24 lines; overflow is elided at the head).
/// Tool results exceeding this line count (or [`STEP_COLLAPSE_MIN_BYTES`] bytes) are collapsed by default.
/// Short output (success/failure of a command, a few lines) is not worth collapsing and is shown as-is.
pub(crate) const STEP_COLLAPSE_MIN_LINES: usize = 6;
pub(crate) const STEP_COLLAPSE_MIN_BYTES: usize = 400;

/// **Threshold for collapsing user input (User entries) by default**. Pasting logs or long specs would
/// fill the transcript with the user's own input, pushing the agent's response off screen
/// (user report 2026-09-09). Both line count and bytes are checked because a long paste without newlines
/// (wrapping into dozens of display lines) should be collapsed the same way.
pub(crate) const USER_COLLAPSE_MIN_LINES: usize = 12;
pub(crate) const USER_COLLAPSE_MIN_BYTES: usize = 1000;
/// Number of leading lines shown when collapsed. Keep enough to tell "what was sent" (do not hide everything).
pub(crate) const USER_PREVIEW_LINES: usize = 8;
/// Number of leading characters shown when collapsed (limit for a single-line long paste).
pub(crate) const USER_PREVIEW_CHARS: usize = 400;

/// Side length in px of the hover action buttons (collapse, copy) on a transcript entry.
/// They overlay the body, so a 1px border shows the clickable area. At 22px we kept getting "too small, hard to hit"
/// feedback, so 28px (2026-09-09).
pub(crate) const ENTRY_CONTROL_SIZE: f32 = 28.;

/// Maximum height (px) of the "current question" band pinned at the top of the transcript when expanded.
/// The original bug was the band growing and pushing the answer off screen, so the limit stays even when expanded
/// (overflow scrolls inside the band).
pub(crate) const PINNED_PROMPT_MAX_HEIGHT: f32 = 160.;

/// Decide the body shown in the pinned band and whether to show ▸ (expand/collapse).
///
/// **The collapsed side is always one line**. This guarantees the band height; even a question with newlines does not grow the band by its line count
/// (`truncate()` only collapses horizontal overflow). For short questions that lose nothing when collapsed, show no control.
pub(crate) fn pinned_prompt_body(prompt: &str, expanded: bool) -> (SharedString, bool) {
    let folded = flatten_digest_line(prompt);
    let foldable = folded.as_ref() != prompt.trim();
    if foldable && expanded {
        return (SharedString::from(prompt.trim().to_string()), true);
    }
    (folded, foldable)
}

/// Whether this User entry is worth collapsing (i.e. a long input).
pub(crate) fn user_entry_foldable(text: &str) -> bool {
    text.lines().count() > USER_COLLAPSE_MIN_LINES || text.len() > USER_COLLAPSE_MIN_BYTES
}

/// Leading portion shown when collapsed. Cut by lines or by characters (so long text without newlines also shrinks).
/// Append `…` to indicate there is more.
pub(crate) fn user_entry_preview(text: &str) -> SharedString {
    let head: String = text
        .lines()
        .take(USER_PREVIEW_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let clipped: String = head.chars().take(USER_PREVIEW_CHARS).collect();
    let truncated = clipped.len() < text.len();
    if truncated {
        SharedString::from(format!("{}…", clipped.trim_end()))
    } else {
        SharedString::from(clipped)
    }
}

/// Threshold for collapsing fenced code blocks in AI response bodies. Code longer than this is by default
/// shown only for the first [`CODE_COLLAPSE_HEAD_LINES`] lines, with the rest toggleable (prevents the latest output just above the input from
/// taking over the screen). Short code is not worth collapsing and is shown as-is.
pub(crate) const CODE_COLLAPSE_MIN_LINES: usize = 12;
pub(crate) const CODE_COLLAPSE_HEAD_LINES: usize = 8;

/// Limit for putting the tool name and path on one line in a step heading (beyond this, the path moves to the next line).
/// Keep only short names like `Read README.md` + a path on the same line; let long titles focus on wrapping.
pub(crate) const STEP_TITLE_INLINE_MAX_CHARS: usize = 48;

/// Tool arguments (Bash commands, etc.) longer than this (or containing newlines) are collapsed to one line by default,
/// expandable by clicking ▸ (same as results ⎿, Thinking, and code). Short paths and commands are
/// not worth collapsing and are shown as-is.
pub(crate) const STEP_ARGS_COLLAPSE_MIN_CHARS: usize = 80;

/// Header summary for collapsed tool arguments (the ⏺ argument line). Show only the first line, appending ⋯ if there is more
/// (so multi-line commands do not take over the transcript; horizontal overflow is clipped with overflow_hidden).
pub(crate) fn step_args_preview(tool: &str, args: &str) -> SharedString {
    if args.contains('\n') && infer_language_from_tool_argument(tool).is_some() {
        return SharedString::from(i18n::t!(
            "agent.result_lines",
            "n" => args.lines().count().max(1)
        ));
    }
    let first_line = args.lines().next().unwrap_or("").trim_end();
    let has_more = args.trim_end() != first_line;
    if has_more {
        SharedString::from(format!("{first_line} ⋯"))
    } else {
        SharedString::from(first_line.to_string())
    }
}

/// Header summary for a collapsed tool result (⎿). Multiple lines show "N lines"; a single line is shown briefly truncated.
pub(crate) fn step_result_summary(result: &str, line_count: usize) -> SharedString {
    if line_count > 1 {
        SharedString::from(i18n::t!("agent.result_lines", "n" => line_count))
    } else {
        let line = result.trim();
        if line.chars().count() > 72 {
            let head: String = line.chars().take(72).collect();
            SharedString::from(format!("{head}…"))
        } else {
            SharedString::from(line.to_string())
        }
    }
}

/// Number of **head** and **tail** lines kept from tool output shown in the transcript.
///
/// Previously it was "only the last 24 lines". The collapsed summary said `⎿ ▸ N lines`, but N was
/// the count **after rounding**, so expanding showed only the rounded 24 lines (the collapse was lying).
/// We keep the head too because you want the beginning of a `Read` result and the end of a `cargo build` result.
/// Rather than deciding per tool which end to keep, keeping both ends is simpler and never misses.
pub(crate) const OUTPUT_HEAD_LINES: usize = 100;
pub(crate) const OUTPUT_TAIL_LINES: usize = 100;

/// Round tool output for the transcript. Returns `(body to show, line count before rounding)`.
///
/// The line count is returned separately to show the **original size** in the collapsed summary. Since we do not keep the full text,
/// we cannot promise "you will see everything if you open it", but at least we honestly show "how big it was".
pub(crate) fn cap_output(text: &str) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len().max(1);
    if lines.len() <= OUTPUT_HEAD_LINES + OUTPUT_TAIL_LINES + 1 {
        return (text.trim_end().to_string(), total);
    }
    let hidden = lines.len() - OUTPUT_HEAD_LINES - OUTPUT_TAIL_LINES;
    let head = lines[..OUTPUT_HEAD_LINES].join("\n");
    let tail = lines[lines.len() - OUTPUT_TAIL_LINES..].join("\n");
    (
        format!(
            "{head}\n{}\n{tail}",
            i18n::t!("agent.output_truncated", "n" => hidden)
        ),
        total,
    )
}

pub(crate) fn entry_plain_text(entry: &Entry) -> String {
    match entry {
        Entry::User(text) | Entry::Thinking(text) | Entry::Agent(text) | Entry::Notice(text) => {
            text.to_string()
        }
        Entry::AutoPrompt(auto) => auto.text.to_string(),
        Entry::Step {
            tool, args, result, ..
        } => match result {
            Some(result) => format!("{tool} {args}\n{result}"),
            None => format!("{tool} {args}"),
        },
        Entry::Checkpoint { label, .. } => format!("checkpoint — {label}"),
        Entry::Shell(run) => run.plain_text(),
        Entry::Question(record) => {
            let outcome = match record.outcome {
                Some(QuestionOutcome::Answered) => record.answer.join(" · "),
                Some(QuestionOutcome::Declined) => i18n::t!("agent.question_declined"),
                Some(QuestionOutcome::Cancelled) => i18n::t!("agent.question_cancelled"),
                None => i18n::t!("agent.question_unanswered"),
            };
            format!("{}\n↳ {outcome}", record.message)
        }
    }
}
