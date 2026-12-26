//! todos — reading and writing the Todo board's source of truth, `.mycoder/todos.md` (M12-10).
//!
//! Same approach as settings: "**the file is the truth**; UI/CLI/AI are just writers".
//! - Markdown checkboxes (`- [ ]` / `- [x]`) plus date headings (`# 2026-07-17`)
//! - Both a checkbox click in the UI and an AI completion report come down to **the same file rewrite**
//! - Updates rely on watch (M10), so the board follows changes from any writer
//!
//! Parsing is line-oriented and **preserves line numbers**; a toggle only rewrites `[ ]`↔`[x]` on the target line
//! (all other content, blank lines, and comments are not changed by a single byte).

use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};

/// One item on the board. `line` is the 0-based line number (the target of a toggle rewrite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    pub line: usize,
    pub text: String,
    pub done: bool,
    /// The most recent heading (`# ...`). Dates are expected, but the content is free-form.
    pub section: Option<String>,
}

/// The location of the board file (`.mycoder/todos.md` at the project root).
pub fn todos_path(root: &Path) -> PathBuf {
    root.join(".mycoder").join("todos.md")
}

/// Extract items from Markdown text (`- [ ]` / `- [x]`; indentation and uppercase X are allowed).
pub fn parse_todos(text: &str) -> Vec<TodoItem> {
    let mut items = Vec::new();
    let mut section: Option<String> = None;
    for (line, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        if let Some(heading) = trimmed.strip_prefix('#') {
            section = Some(heading.trim_start_matches('#').trim().to_string());
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("- [") else {
            continue;
        };
        let Some((mark, body)) = rest.split_once(']') else {
            continue;
        };
        let done = match mark {
            " " | "" => false,
            "x" | "X" => true,
            _ => continue, // do not treat "- [?]" etc. as items
        };
        items.push(TodoItem {
            line,
            text: body.trim().to_string(),
            done,
            section: section.clone(),
        });
    }
    items
}

/// Return the full text with the checkbox on line `line` toggled, plus the new `done`. `None` if the line is not an item.
pub fn toggle_todo_line(text: &str, line: usize) -> Option<(String, bool)> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let target = lines.get(line)?;
    let (new_line, now_done) = if let Some(position) = target.find("- [ ]") {
        (
            format!("{}- [x]{}", &target[..position], &target[position + 5..]),
            true,
        )
    } else {
        let position = target.find("- [x]").or_else(|| target.find("- [X]"))?;
        (
            format!("{}- [ ]{}", &target[..position], &target[position + 5..]),
            false,
        )
    };
    lines[line] = &new_line;
    Some((lines.join("\n"), now_done))
}

/// Read the board (empty if absent).
pub fn read_todos_on(host: &dyn Host, root: &Path) -> Vec<TodoItem> {
    let path = todos_path(root);
    let Ok(content) = host.read_file(&path) else {
        return Vec::new();
    };
    parse_todos(&String::from_utf8_lossy(&content.bytes))
}

/// Toggle the checkbox on line `line` and write the file back. Returns the new `done`.
pub fn toggle_todo_on(host: &dyn Host, root: &Path, line: usize) -> Result<bool> {
    let path = todos_path(root);
    let content = host.read_file(&path).context("cannot read todos.md")?;
    let text = String::from_utf8_lossy(&content.bytes).to_string();
    let (new_text, now_done) =
        toggle_todo_line(&text, line).context("that line is not a checkbox")?;
    host.write_file(&path, new_text.as_bytes(), host::WriteCondition::Any)
        .context("cannot write todos.md")?;
    Ok(now_done)
}

/// Append an item under today's heading (create the heading or file if absent).
pub fn add_todos_on(host: &dyn Host, root: &Path, texts: &[String], today: &str) -> Result<()> {
    let path = todos_path(root);
    let current = host
        .read_file(&path)
        .map(|content| String::from_utf8_lossy(&content.bytes).to_string())
        .unwrap_or_default();
    let new_text = append_todos(&current, texts, today);
    host.write_file(&path, new_text.as_bytes(), host::WriteCondition::Any)
        .context("cannot write todos.md")?;
    Ok(())
}

/// Append one item to the board under today's heading (from the board's + / inline input, "Add Todo").
/// The date comes from that machine's `date +%F` (for remote, that machine's today = the working location's time is the truth).
/// Empty text is not added. Updates rely on watch (same path as other writers).
pub fn add_todo_on(host: &dyn Host, root: &Path, text: &str) -> Result<()> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "do not add an empty item");
    let today = today_on(host, root)?;
    add_todos_on(host, root, &[text.to_string()], &today)
}

/// Today's date (`YYYY-MM-DD`) from the machine that owns `root` (`date +%F`; for remote projects
/// that machine's today = the working location's time is the truth).
fn today_on(host: &dyn Host, root: &Path) -> Result<String> {
    let output = host
        .run_command(&host::CommandSpec::new("date", root).args(["+%F"]))
        .context("failed to get the date")?;
    let today = String::from_utf8_lossy(&output.stdout).trim().to_string();
    anyhow::ensure!(!today.is_empty(), "date is empty");
    Ok(today)
}

/// The pure part of appending: if a `# today` heading exists, append to the end of that section; otherwise create a section at the **top**
/// (dates in reverse order, stacking newer ones on top, reads better on the board).
pub fn append_todos(current: &str, texts: &[String], today: &str) -> String {
    let entry_lines: Vec<String> = texts
        .iter()
        .map(|text| format!("- [ ] {}", text.trim()))
        .collect();
    let heading = format!("# {today}");
    let mut lines: Vec<String> = if current.is_empty() {
        Vec::new()
    } else {
        current.split('\n').map(str::to_string).collect()
    };
    // Look for an existing today heading.
    let heading_index = lines.iter().position(|line| line.trim() == heading);
    match heading_index {
        Some(index) => {
            // Find the end of the section (next heading or EOF) and insert after the last non-empty line before it.
            let mut insert_at = lines.len();
            for (offset, line) in lines.iter().enumerate().skip(index + 1) {
                if line.trim_start().starts_with('#') {
                    insert_at = offset;
                    break;
                }
            }
            while insert_at > index + 1 && lines[insert_at - 1].trim().is_empty() {
                insert_at -= 1;
            }
            for (offset, entry) in entry_lines.into_iter().enumerate() {
                lines.insert(insert_at + offset, entry);
            }
        }
        None => {
            let mut block = vec![heading];
            block.extend(entry_lines);
            block.push(String::new());
            // Stack at the top (before existing content).
            block.extend(lines);
            lines = block;
        }
    }
    let joined = lines.join("\n");
    if joined.ends_with('\n') {
        joined
    } else {
        format!("{joined}\n")
    }
}

/// ✨Generate today's plan and append it to the board (returns the item count). The date comes from that machine's `date +%F`
/// (for remote, that machine's today = the working location's time is the truth). `template` is the default agent's
/// one-shot generation template ([`crate::oneshot_text_on`]); `model` = the Chat composer's remembered model.
pub fn daily_plan_on(
    host: &dyn Host,
    root: &Path,
    template: &str,
    model: Option<&str>,
) -> Result<usize> {
    let items = draft_daily_plan_on(host, root, template, model)?;
    let today = today_on(host, root)?;
    let count = items.len();
    add_todos_on(host, root, &items, &today)?;
    Ok(count)
}

/// ✨Prompt for today's plan ([`draft_daily_plan_on`]). Contains no quotes, `$`, or backticks (so it can be embedded directly in
/// the double quotes of `sh -c`). "Do not open files" = do not let the agent explore files (helps both speed and
/// output purity).
pub(crate) const DAILY_PLAN_PROMPT: &str =
    "Using only the material on stdin, suggest three to five \
    development tasks for today. Write each as a short English imperative (at most 100 characters, \
    no final period), one task per line. Use only the given material. Do not open files or the \
    repository. Answer immediately without using tools. Output only the task lines: no preamble, \
    notes, numbers, checkboxes, headings or explanations.";

/// ✨Today's plan: pass a ROADMAP excerpt + git status + unfinished board items to the default agent's CLI
/// and get a draft of 3–5 things to do today (same shape as `ai_commit_message`, M12-10).
pub fn draft_daily_plan_on(
    host: &dyn Host,
    root: &Path,
    template: &str,
    model: Option<&str>,
) -> Result<Vec<String>> {
    // Gather material: start of ROADMAP + git status + unfinished board items (missing ones are ignored).
    let script = "{ echo '--- git status ---'; git status --short | head -40; \
           echo '--- ROADMAP (first 200 lines) ---'; head -200 docs/ROADMAP.md 2>/dev/null; \
           echo '--- unfinished board items ---'; grep -n -- '- \\[ \\]' .mycoder/todos.md 2>/dev/null | head -20; \
        }";
    // Uses `head` / `grep` / `{ }` grouping = assumes POSIX. Explicitly rejected on local Windows.
    anyhow::ensure!(
        host.has_posix_shell(),
        "this feature assumes a POSIX shell and is not yet available on Windows"
    );
    let output = host
        .run_command(&host.shell_script(script, root))
        .context("cannot gather material for today's plan")?;
    let material = String::from_utf8_lossy(&output.stdout).to_string();
    let stdout = crate::oneshot_text_on(host, root, &material, template, DAILY_PLAN_PROMPT, model)?;
    let items = parse_plan_lines(&stdout);
    anyhow::ensure!(!items.is_empty(), "generated result is empty");
    Ok(items)
}

/// Pick just the task lines out of the agent's answer (defense against preambles and notes).
/// Drop explanatory sentences, Japanese note lines, headings and lines over 100 characters.
fn parse_plan_lines(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches("- ")
                .trim_start_matches("[ ]")
                .trim()
        })
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("--")
                && !line.starts_with('※')
                && !line.starts_with('#')
                && !line.ends_with('\u{3002}')
                && line.chars().count() <= 100
        })
        .map(str::to_string)
        .take(6)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: &str =
        "# 2026-07-17\n- [ ] Review feedback\n- [x] Morning meeting\n\n# 2026-07-16\n- [ ] Leftover work\n";

    #[test]
    fn parse_reads_items_with_sections_and_lines() {
        let items = parse_todos(BOARD);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].text, "Review feedback");
        assert_eq!(items[0].line, 1);
        assert!(!items[0].done);
        assert_eq!(items[0].section.as_deref(), Some("2026-07-17"));
        assert!(items[1].done);
        assert_eq!(items[2].section.as_deref(), Some("2026-07-16"));
    }

    #[test]
    fn toggle_flips_only_target_line() {
        // unchecked → checked.
        let (text, done) = toggle_todo_line(BOARD, 1).unwrap();
        assert!(done);
        assert!(text.contains("- [x] Review feedback"));
        // other lines are unchanged.
        assert!(text.contains("- [x] Morning meeting"));
        assert!(text.contains("- [ ] Leftover work"));
        // checked → unchecked (round trip).
        let (text2, done2) = toggle_todo_line(&text, 1).unwrap();
        assert!(!done2);
        assert_eq!(text2, BOARD);
        // heading lines return None.
        assert!(toggle_todo_line(BOARD, 0).is_none());
    }

    #[test]
    fn plan_lines_survive_noisy_output() {
        // Guard against a real mixed output of "preamble + tasks + notes" (2026-07-17).
        let noisy = "I checked the actual files. Since the material was empty, I will work from the code's actual state\u{3002}\n\
            \n\
            Address the review comments on PR #42\n\
            Turn sample.rs into a Cargo project and make cargo test pass\n\
            Prepare the benchmark measurement for parse_port\n\
            \n\
            \u{203b} Note: entries of unknown origin were not included.";
        let items = parse_plan_lines(noisy);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], "Address the review comments on PR #42");
        assert!(items.iter().all(|line| !line.contains('\u{203b}')));
    }

    #[test]
    fn append_creates_heading_or_extends_section() {
        // No heading → create a section at the top.
        let empty = append_todos("", &["Task A".into()], "2026-07-17");
        assert!(empty.starts_with("# 2026-07-17\n- [ ] Task A\n"));
        // Existing today heading → append at the end of the section (before the next date).
        let appended = append_todos(BOARD, &["New task".into()], "2026-07-17");
        let plan_position = appended.find("- [ ] New task").unwrap();
        let next_heading = appended.find("# 2026-07-16").unwrap();
        assert!(plan_position < next_heading);
        // Yesterday's section is unchanged.
        assert!(appended.contains("# 2026-07-16\n- [ ] Leftover work"));
    }
}
