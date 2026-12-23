//! One-button Markdown export: the whole thread or a single response to the clipboard.
//!
//! Pure functions over `&[Entry]`. They run **only on click** — never per frame — so the
//! O(entries) String build never touches the render loop.

use std::ops::Range;

use super::*;

const TICK: char = '`';

/// Fence long enough for a body that itself contains fences (CommonMark: the longer fence wins).
fn fence_for(body: &str) -> String {
    let mut longest = 3;
    for line in body.lines() {
        let run = line.trim_start().chars().take_while(|c| *c == TICK).count();
        longest = longest.max(run + 1);
    }
    (0..longest).map(|_| TICK).collect::<String>()
}

fn push_blockquote(out: &mut String, body: &str) {
    for line in body.lines() {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
}

/// First line of tool args for the one-line step header.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn push_step(out: &mut String, tool: &str, args: &str, result: Option<&str>) {
    out.push_str("**\u{23FA} ");
    out.push_str(tool);
    out.push_str("** ");
    out.push_str(&ellipsize_middle(first_line(args), 120));
    out.push_str("\n\n");
    if let Some(result) = result.filter(|result| !result.trim().is_empty()) {
        let (capped, _total) = cap_output(result);
        let fence = fence_for(&capped);
        out.push_str(&fence);
        out.push('\n');
        out.push_str(capped.trim_end());
        out.push('\n');
        out.push_str(&fence);
        out.push_str("\n\n");
    }
}

fn agent_heading(out: &mut String, done: &mut bool) {
    if !*done {
        out.push_str("## Agent\n\n");
        *done = true;
    }
}

/// Markdown for a slice of entries (`range` indexes into `entries`).
fn entries_to_markdown(entries: &[Entry], range: Range<usize>) -> String {
    let mut out = String::new();
    let mut agent_heading_done = false;
    // One `## Agent` heading per response segment (between two questions), however many
    // text/step entries it consists of.
    for entry in &entries[range] {
        match entry {
            Entry::User(text) => {
                out.push_str("## You\n\n");
                out.push_str(text.trim());
                out.push_str("\n\n");
                agent_heading_done = false;
            }
            Entry::Agent(text) => {
                agent_heading(&mut out, &mut agent_heading_done);
                out.push_str(text.trim());
                out.push_str("\n\n");
            }
            Entry::Thinking(text) => {
                agent_heading(&mut out, &mut agent_heading_done);
                push_blockquote(&mut out, &format!("\u{1F4AD} {}", text.trim()));
                out.push('\n');
            }
            Entry::AutoPrompt(auto) => {
                agent_heading(&mut out, &mut agent_heading_done);
                push_blockquote(&mut out, &format!("\u{27F3} {}", auto.text.trim()));
                out.push('\n');
            }
            Entry::Step {
                tool, args, result, ..
            } => {
                agent_heading(&mut out, &mut agent_heading_done);
                push_step(&mut out, tool, args, result.as_deref());
            }
            Entry::Shell(run) => {
                agent_heading(&mut out, &mut agent_heading_done);
                out.push_str("**\u{23FA} you ran** ");
                out.push_str(&ellipsize_middle(first_line(&run.command), 120));
                out.push_str("\n\n");
                if !run.output.trim().is_empty() {
                    let fence = fence_for(&run.output);
                    out.push_str(&fence);
                    out.push('\n');
                    out.push_str(run.output.trim_end());
                    out.push('\n');
                    out.push_str(&fence);
                    out.push_str("\n\n");
                }
            }
            Entry::Notice(text) => {
                out.push_str(&format!("*{}*\n\n", text.trim()));
            }
            Entry::Checkpoint { label, .. } => {
                out.push_str(&format!("*checkpoint: {}*\n\n", label));
            }
            Entry::Question(record) => {
                agent_heading(&mut out, &mut agent_heading_done);
                out.push_str(&format!("**\u{2731} {}**\n\n", record.message.trim()));
                if let Some(outcome) = record.outcome {
                    let answer = match outcome {
                        QuestionOutcome::Answered if !record.answer.is_empty() => {
                            record.answer.join(" · ")
                        }
                        QuestionOutcome::Answered => i18n::t!("agent.question_unanswered"),
                        QuestionOutcome::Declined => i18n::t!("agent.question_declined"),
                        QuestionOutcome::Cancelled => i18n::t!("agent.question_cancelled"),
                    };
                    out.push_str(&format!("\u{21B3} {answer}\n\n"));
                }
            }
        }
    }
    if out.is_empty() {
        return out;
    }
    format!("{}\n", out.trim_end())
}

/// The whole thread as Markdown: `## You` / `## Agent` headings, code fences preserved,
/// tool steps as one-line headers plus capped output blocks.
pub(crate) fn thread_to_markdown(entries: &[Entry]) -> String {
    entries_to_markdown(entries, 0..entries.len())
}

/// Markdown for the response around `entry_index`: the question it answers plus everything
/// up to (not including) the next question. Self-contained, so it can be shared on its own.
pub(crate) fn response_to_markdown(entries: &[Entry], entry_index: usize) -> String {
    let index = entry_index.min(entries.len().saturating_sub(1));
    let start = entries[..index]
        .iter()
        .rposition(|entry| matches!(entry, Entry::User(_)))
        .unwrap_or(0);
    let end = entries[index + 1..]
        .iter()
        .position(|entry| matches!(entry, Entry::User(_)))
        .map_or(entries.len(), |offset| index + 1 + offset);
    entries_to_markdown(entries, start..end)
}
