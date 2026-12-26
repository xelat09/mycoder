//! AI helper prompts and one-shot generation for inline edits, commit messages and names.

use crate::git::command::{ensure_command_success, git_fail_message, run_git};
use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

// ── AI commit message generation (M8: AI-agent-native; pass the diff to the default agent's CLI) ──

/// Generate one commit message by passing tracked changes (`git diff HEAD`) to the default agent's CLI.
/// `template` = the default agent's one-shot template ([`oneshot_text_on`]; Claude Code / Codex / OpenCode).
/// `prompt` = the instruction, usually resolved from the `commit_message_prompt` setting via
/// [`commit_message_prompt`]. Returns Err when there is no diff, the CLI is missing, or generation fails.
/// It runs through `host`, so it also works on remote projects (as long as the CLI is installed there).
pub fn ai_commit_message_on(
    host: &dyn Host,
    dir: &Path,
    template: &str,
    prompt: &str,
    model: Option<&str>,
) -> Result<String> {
    // Mirror what `git commit` will take: the index when something is staged (the commit path only
    // runs `git add -A` when nothing is), otherwise the whole working tree. On an unborn HEAD
    // `git diff HEAD` is an error, so use the empty index (`git diff --cached`) / plain `git diff`.
    let staged = git_diff_on(host, dir, &["diff", "--cached"])?;
    let (diff, include_untracked) = if !staged.trim().is_empty() {
        (staged, false)
    } else if head_exists_on(host, dir)? {
        (git_diff_on(host, dir, &["diff", "HEAD"])?, true)
    } else {
        (git_diff_on(host, dir, &["diff"])?, true)
    };
    // A diff cannot see untracked (new) files, yet the commit stages them — list them so "new files
    // only" work is summarizable instead of failing with "no diff" while the panel clearly shows
    // changes.
    let untracked = if include_untracked {
        untracked_files_on(host, dir)?
    } else {
        Vec::new()
    };
    let Some(input) = commit_message_input(&diff, &untracked) else {
        anyhow::bail!("no diff (stage or edit something first)");
    };
    let message = oneshot_text_on(host, dir, &input, template, prompt, model)?;
    anyhow::ensure!(!message.trim().is_empty(), "generated result is empty");
    Ok(message.trim().to_string())
}

/// Stdout of a git command, as text (fails with the command's message when git does).
fn git_diff_on(host: &dyn Host, dir: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(host, dir, args.iter().copied()).context("can't run git diff")?;
    ensure_command_success(&output, "can't get the diff")?;
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Whether HEAD resolves (false on an unborn branch, where `git diff HEAD` would fail).
fn head_exists_on(host: &dyn Host, dir: &Path) -> Result<bool> {
    let output = run_git(host, dir, ["rev-parse", "--verify", "--quiet", "HEAD"])
        .context("can't check HEAD")?;
    Ok(output.success())
}

/// Untracked (new) files (`git ls-files --others --exclude-standard`), one path per line.
fn untracked_files_on(host: &dyn Host, dir: &Path) -> Result<Vec<String>> {
    let output = run_git(host, dir, ["ls-files", "--others", "--exclude-standard"])
        .context("can't list untracked files")?;
    ensure_command_success(&output, "can't list untracked files")?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// How many untracked paths are listed (a huge untracked tree must not crowd out the diff).
const COMMIT_UNTRACKED_MAX: usize = 50;

/// Input text for the commit-message helper: the bounded tracked diff plus a listing of new
/// (untracked) files — a diff cannot see those, yet the commit stages them. The diff is bounded
/// first so the untracked section always survives truncation. `None` when there is nothing at all
/// to describe.
fn commit_message_input(diff: &str, untracked: &[String]) -> Option<String> {
    let diff = bound_diff_for_commit_message(diff);
    let has_diff = !diff.trim().is_empty();
    if !has_diff && untracked.is_empty() {
        return None;
    }
    let mut input = String::new();
    if has_diff {
        input.push_str(&diff);
        if !input.ends_with('\n') {
            input.push('\n');
        }
    }
    if !untracked.is_empty() {
        input.push_str(if has_diff {
            "\nAlso new (untracked; they are part of this commit):\n"
        } else {
            "No tracked changes; these files are new (untracked):\n"
        });
        for path in untracked.iter().take(COMMIT_UNTRACKED_MAX) {
            input.push_str("- ");
            input.push_str(path);
            input.push('\n');
        }
        if untracked.len() > COMMIT_UNTRACKED_MAX {
            input.push_str(&format!(
                "- ... and {} more new files\n",
                untracked.len() - COMMIT_UNTRACKED_MAX
            ));
        }
    }
    Some(input)
}

/// Rewrite selected code according to a natural-language instruction (⌘I inline edit, M12-8).
/// Pass "instruction + target code" to the default agent's CLI (`template`, [`oneshot_text_on`]) **via a temp file**,
/// and receive only the rewritten code. Since both go through files, there's no shell-quoting concern.
/// Via the host, so it works remotely too (if the CLI is available).
pub fn inline_rewrite_on(
    host: &dyn Host,
    dir: &Path,
    instruction: &str,
    code: &str,
    template: &str,
    model: Option<&str>,
) -> Result<String> {
    // Normalize the instruction to one line (keep the payload structure simple).
    let instruction = instruction.replace(['\n', '\r'], " ");
    let payload = format!("Instruction: {instruction}\n--- Code to rewrite ---\n{code}");
    let text = oneshot_text_on(host, dir, &payload, template, INLINE_REWRITE_PROMPT, model)?;
    // Match the original code's trailing newline (LLMs tend to add one → remove diff noise).
    let text = if code.ends_with('\n') {
        format!("{}\n", text.trim_end_matches('\n'))
    } else {
        text.trim_end_matches('\n').to_string()
    };
    anyhow::ensure!(!text.trim().is_empty(), "generated result is empty");
    Ok(text)
}

/// Generate one shell command from natural language (⌘I terminal counterpart, M12-8).
/// The generated command is **inserted only** (the caller leaves execution to the user's Enter).
pub fn inline_command_on(
    host: &dyn Host,
    dir: &Path,
    instruction: &str,
    template: &str,
    model: Option<&str>,
) -> Result<String> {
    let instruction = instruction.replace(['\n', '\r'], " ");
    let payload = format!("Task: {instruction}");
    let text = oneshot_text_on(host, dir, &payload, template, INLINE_COMMAND_PROMPT, model)?;
    // Only the first non-empty line (even if multiple lines are returned, keep one command).
    let command = first_nonempty_line(&text).to_string();
    anyhow::ensure!(!command.is_empty(), "generated result is empty");
    Ok(command)
}

/// Get a concise one-line thread title from the opening of a conversation (AI auto-naming, #6).
/// Same shape as `inline_command_on` (temp file avoids shell quoting; via the host, so it works remotely too).
/// Failure (CLI missing, empty response) is `Err`; the caller quietly keeps the default name.
pub fn name_thread_on(
    host: &dyn Host,
    dir: &Path,
    excerpt: &str,
    template: &str,
    model: Option<&str>,
) -> Result<String> {
    oneshot_line_on(host, dir, excerpt, template, THREAD_TITLE_PROMPT, 24, model)
}

// Fixed instructions mycoder passes to the default agent's CLI for its own helper tasks.
// Do not include quotes, dollar signs or backticks: they are embedded in double quotes for sh -c.

/// Instruction for inline edits ([`inline_rewrite_on`]).
const INLINE_REWRITE_PROMPT: &str =
    "Follow the instruction on the first line and rewrite the code after the separator. \
     Output only the full rewritten code. Do not add commentary, explanations or code fences. \
     Keep the original indentation and blank lines. Answer immediately without using tools.";

/// Instruction for command generation ([`inline_command_on`]).
const INLINE_COMMAND_PROMPT: &str =
    "Output a single shell command that does what the input asks for. Target zsh on macOS. \
     Answer immediately without using tools. Output only the command: no explanation, preamble \
     or code fences.";

/// Instruction for AI commit messages ([`ai_commit_message_on`]). Follows Conventional Commits 1.0.0
/// (https://www.conventionalcommits.org/en/v1.0.0/). Embedded in a shell command as the template's
/// `{prompt}`, so it must stay one line without double quotes, `$` or backticks
/// ([`settings_core::validate_commit_message_prompt`]; a project test keeps this const honest).
/// Its first characters are also a session-list hiding prefix ([`helper_prompts`]), so keep the opening.
const COMMIT_MESSAGE_PROMPT: &str =
    "Read the git diff below and write one commit message in English that follows Conventional \
     Commits 1.0.0. First line: type(scope): short summary in the imperative mood, at most 72 \
     characters, no trailing period. type is one of feat, fix, docs, style, refactor, perf, test, \
     build, ci, chore or revert; the scope is optional. Mark breaking changes with an exclamation \
     mark after type(scope) or a BREAKING CHANGE: footer. After a blank line you may add a short \
     body explaining what and why. The diff may be truncated; summarize only what you can see. \
     Answer immediately without using tools. Output only the message body: no preamble, \
     explanation, quotation marks or code fences.";

/// The commit-message instruction in use: the user's `commit_message_prompt` setting when set,
/// otherwise the built-in Conventional Commits instruction ([`COMMIT_MESSAGE_PROMPT`]).
pub fn commit_message_prompt(custom: &str) -> &str {
    if custom.trim().is_empty() {
        COMMIT_MESSAGE_PROMPT
    } else {
        custom
    }
}

/// Instruction for automatic thread titles ([`name_thread_on`]).
const THREAD_TITLE_PROMPT: &str =
    "The input is the opening of a conversation with an agent. Give it a short English title. \
     At most 24 characters, no punctuation, quotes, numbering or symbols. Answer immediately \
     without using tools. Output only the title on one line.";

/// Cap the diff passed to the commit-message helper: huge diffs make generation slow and add little
/// to a short message. Keeps the beginning (file headers and first hunks) and marks truncation.
const COMMIT_DIFF_MAX_LINES: usize = 400;
const COMMIT_DIFF_MAX_LINE_CHARS: usize = 500;

fn bound_diff_for_commit_message(diff: &str) -> String {
    let mut result = String::new();
    let mut truncated = false;
    for (index, line) in diff.lines().enumerate() {
        if index >= COMMIT_DIFF_MAX_LINES {
            truncated = true;
            break;
        }
        let shortened: String = line.chars().take(COMMIT_DIFF_MAX_LINE_CHARS).collect();
        truncated |= shortened.chars().count() < line.chars().count();
        result.push_str(&shortened);
        result.push('\n');
    }
    if truncated {
        result.push_str("... diff truncated ...\n");
    }
    result
}

/// Instruction for branch naming ([`name_branch_on`]).
const BRANCH_NAME_PROMPT: &str =
    "The input describes work requested from an agent. Give that work a git branch name. \
     Use two to five lowercase English words joined by hyphens. No symbols, slashes or quotes. \
     Answer immediately without using tools. Output only the branch name on one line.";

/// Instructions mycoder sends to the agent CLI for its own tasks (inline edits, command generation,
/// naming, commit messages, the daily plan). These conversations also appear in the agent's session
/// list (ACP session/list), so the history view hides them by their leading text (O15).
pub fn helper_prompts() -> &'static [&'static str] {
    &[
        INLINE_REWRITE_PROMPT,
        INLINE_COMMAND_PROMPT,
        THREAD_TITLE_PROMPT,
        COMMIT_MESSAGE_PROMPT,
        BRANCH_NAME_PROMPT,
        crate::todos::DAILY_PLAN_PROMPT,
    ]
}

/// First non-empty line, trimmed (`""` when there is none).
fn first_nonempty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// Generic one-line generation (shared by thread naming and Tier 2 transition snapshot summaries, FLEET-CONTROL-PLAN P4).
/// Take the first non-empty line from [`oneshot_text_on`]'s result, strip quotes, and truncate to `max_chars`.
pub fn oneshot_line_on(
    host: &dyn Host,
    dir: &Path,
    input: &str,
    template: &str,
    prompt: &str,
    max_chars: usize,
    model: Option<&str>,
) -> Result<String> {
    let text = oneshot_text_on(host, dir, input, template, prompt, model)?;
    // First non-empty line; strip surrounding quotes/brackets/whitespace; clamp to `max_chars` (curb LLM verbosity).
    let line: String = first_nonempty_line(&text)
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '\u{300c}' | '\u{300d}' | '\u{300e}' | '\u{300f}' | '\u{3000}' | ' '
            )
        })
        .chars()
        .take(max_chars)
        .collect();
    anyhow::ensure!(!line.trim().is_empty(), "oneshot result is empty");
    Ok(line.trim().to_string())
}

/// Environment variable that carries the helper instruction to the one-shot CLI. The template's
/// `{prompt}` is replaced by `${MYCODER_ONESHOT_PROMPT}` (quote it in the template, as the
/// built-ins do: `"{prompt}"`), so the instruction is expanded by the shell from the environment
/// and its content never becomes shell syntax.
pub const ONESHOT_PROMPT_ENV: &str = "MYCODER_ONESHOT_PROMPT";

/// Environment variable that carries the model the helper CLI should run with (the Chat composer's
/// remembered model for the default agent). Exported only when a model is chosen; a template opts
/// in with the POSIX conditional `${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"}`, so
/// built-ins pass no flag at all when the user has not picked one (`None` = each CLI's own default).
pub const ONESHOT_MODEL_ENV: &str = "MYCODER_ONESHOT_MODEL";

/// Hard limit for one-shot helper CLI calls. A template may add its own shorter timeout.
const ONESHOT_TIMEOUT_SECS: u64 = 60;

/// Distinct temp paths for one call. Process id + a per-process counter + nanoseconds keep
/// concurrent helpers (thread title and commit message, two windows) from sharing files.
fn oneshot_temp_paths() -> (PathBuf, PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let base = format!(
        "/tmp/mycoder-oneshot-{}-{}-{nanos}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    (
        PathBuf::from(format!("{base}.txt")),
        PathBuf::from(format!("{base}.out")),
    )
}

/// Whether the template runs the CLI under its own `timeout` / `gtimeout`. Checked on the template
/// (not the expanded body), so an instruction that happens to contain the word cannot disable the
/// hard cap. A template that already sets its own limit is left alone.
fn template_has_timeout(template: &str) -> bool {
    template
        .split_whitespace()
        .any(|token| token == "timeout" || token == "gtimeout")
}

/// Single-quote a shell string for `sh -c`: an embedded quote closes and reopens the literal.
fn oneshot_sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Generic one-shot generation (shared by commit messages, inline edits, command generation, the daily
/// plan, naming, and summaries).
/// Writes `input` to a temp file, pipes it into the default agent's CLI, and returns the whole output
/// (code fences are stripped).
///
/// `template` = the per-agent shell template (`AgentKind::oneshot`; {prompt} = instruction,
/// {excerpt} = input file, {out} = final-message output file). Each CLI's quirks are absorbed so stdout
/// holds only the clean result: `claude -p` writes plain stdout, `codex exec` dirties stdout with agent
/// output (so --output-last-message + cat is used), and `opencode run` prints only text to stdout when it
/// is not a TTY. `model` (the Chat composer's remembered model) is exported as [`ONESHOT_MODEL_ENV`]
/// and the built-ins add the CLI's `--model` flag only when it is set. Calls are capped at 60 seconds
/// unless the template specifies its own timeout.
///
/// `prompt` is exported as [`ONESHOT_PROMPT_ENV`] and the template's `{prompt}` is replaced by
/// `${MYCODER_ONESHOT_PROMPT}`: its content (quotes, `$`, backticks, newlines) is expanded safely
/// when the template quotes the placeholder (`"{prompt}"`) and never spliced into the script.
/// Only NUL is impossible (an environment value cannot carry it).
pub fn oneshot_text_on(
    host: &dyn Host,
    dir: &Path,
    input: &str,
    template: &str,
    prompt: &str,
    model: Option<&str>,
) -> Result<String> {
    // The script body uses POSIX syntax (pipes, `$?`, `rm -f`), so just swapping the shell won't work.
    // Explicitly refuse on local Windows (WINDOWS-PORT.md §D3) before writing anything.
    anyhow::ensure!(
        host.has_posix_shell(),
        "this feature requires a POSIX shell and isn't available on Windows yet"
    );
    let (temp, out) = oneshot_temp_paths();
    host.write_file(&temp, input.as_bytes(), host::WriteCondition::Any)
        .context("failed to create oneshot temp file")?;
    let body = template
        .replace("{prompt}", &format!("${{{ONESHOT_PROMPT_ENV}}}"))
        .replace("{excerpt}", &temp.display().to_string())
        .replace("{out}", &out.display().to_string());
    // A hung CLI must not block a UI action forever. Use `timeout` when the host has it (Linux),
    // `gtimeout` as the macOS coreutils name, and plain `sh -c` as the last resort. The body goes
    // through a nested `sh -c` in every branch so multi-command templates are one unit; single-quote
    // it so the outer shell cannot reinterpret its redirects, variables or pipes.
    let command = if template_has_timeout(template) {
        body.clone()
    } else {
        let quoted = oneshot_sh_quote(&body);
        format!(
            "if command -v timeout >/dev/null 2>&1; then timeout {secs} sh -c {quoted}; \
             elif command -v gtimeout >/dev/null 2>&1; then gtimeout {secs} sh -c {quoted}; \
             else sh -c {quoted}; fi",
            secs = ONESHOT_TIMEOUT_SECS,
        )
    };
    let script = format!(
        "rm -f {out}; {command}; status=$?; rm -f {temp} {out}; exit $status",
        temp = temp.display(),
        out = out.display()
    );
    // The prompt always rides along; the model only when one is chosen (the built-in templates'
    // `${VAR:+…}` conditional passes no flag at all otherwise).
    let envs = [(ONESHOT_PROMPT_ENV, prompt.to_string())]
        .into_iter()
        .chain(model.map(|model| (ONESHOT_MODEL_ENV, model.to_string())));
    let spec = host.shell_script(script.as_str(), dir).envs(envs);
    let output = match host
        .run_command(&spec)
        .context("generation failed (is the default agent's CLI installed?)")
    {
        Ok(output) => output,
        Err(error) => {
            // The script never ran, so its cleanup did not either.
            let cleanup = format!("rm -f {} {}", temp.display(), out.display());
            let _ = host.run_command(&host.shell_script(&cleanup, dir));
            return Err(error);
        }
    };
    if !output.success() {
        // The CLIs keep their diagnostics on stderr; print the tail so a terminal launch of mycoder
        // shows the raw reason (the toast alone carries only the gist).
        let stderr = String::from_utf8_lossy(&output.stderr);
        let all: Vec<char> = stderr.trim().chars().collect();
        let start = all.len().saturating_sub(400);
        let tail: String = all[start..].iter().collect();
        eprintln!("[oneshot] helper CLI exit {:?}: {tail}", output.status_code);
    }
    anyhow::ensure!(
        output.status_code != Some(124),
        "generation timed out after {} seconds",
        ONESHOT_TIMEOUT_SECS
    );
    anyhow::ensure!(
        output.success(),
        "generation failed: {}",
        git_fail_message(&output)
    );
    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    // Claude Code writes API failures to stdout with exit code 0. Don't use them as answers.
    anyhow::ensure!(
        !raw.trim_start().starts_with("API Error:"),
        "generation failed: {}",
        raw.trim()
    );
    Ok(strip_code_fence(&raw))
}

/// If the output is wrapped in ``` fences, extract the contents (pass through otherwise).
fn strip_code_fence(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with("```") {
        return trimmed.to_string();
    }
    let mut lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() >= 2 && lines.last().is_some_and(|line| line.trim() == "```") {
        lines.pop();
        lines.remove(0);
        return lines.join("\n");
    }
    trimmed.to_string()
}

/// Get a short English phrase for a git branch name from a task description (O23, A23); the caller
/// normalizes it with [`task_slug`]. Failures (missing CLI, empty answer) return `Err` so the name is
/// left unchanged.
pub fn name_branch_on(
    host: &dyn Host,
    dir: &Path,
    excerpt: &str,
    template: &str,
    model: Option<&str>,
) -> Result<String> {
    oneshot_line_on(host, dir, excerpt, template, BRANCH_NAME_PROMPT, 48, model)
}

#[cfg(test)]
mod tests;
