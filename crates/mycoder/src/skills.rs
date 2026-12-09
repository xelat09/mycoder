//! `mycoder skills …` — How to use it for agents (`get`) and distribution of its entrance SKILL.md (`install`).
//! List (`list`).
//!
//! Only the entrance (`agent_skills::stub_skill_md`) is placed in the storage area, and `get` provides the main text for how to use it.
//! The list of commands in the text is `fleet::FLEET_COMMANDS`, `terminal::TERMINAL_COMMANDS`, `mcp::tool_schemas`,
//! Assemble from `TaskPhase::ALL` and `cli_shim::PASSTHROUGH_SUBCOMMANDS` = If you add the command, it will also appear in the main text,
//! Missing commands and flags will not appear in the main text (hand-written explanations will not deviate from the implementation).
//! Methodology source: `docs/site/content/docs/cli/skills.mdx` (MIT) from stablyai/orca@646e9a5.
//! `orca skills get` produces the text that matches the edition). The text was written independently from the implementation of mycoder.

use crate::fleet::{ACTIVITIES, FLEET_COMMANDS};
use crate::terminal::TERMINAL_COMMANDS;
use agent_skills::{InstallOutcome, SkillAgent, SkillScan, SkillScope, StubState};
use anyhow::{Context as _, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use storage::TaskPhase;

const USAGE: &str = "Usage: mycoder skills <get [--full] | install [--agent claude|codex|all] [--project <dir>] [--force] | list [--project <dir>]>";

/// After processing `mycoder skills …`, true (GUI will not open). Failure is exit code 1.
pub(crate) fn run_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("skills") {
        return false;
    }
    if let Err(error) = run(&args[1..]) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
    true
}

/// Process the argument following `skills` (coming via `mycoder cli skills …` from the old `mycodercli` shim).
pub(crate) fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("get") => {
            let full = parse_get_options(&args[1..])?;
            let binary = cli_shim::current_binary()?;
            print!("{}", guide(full, &binary));
            Ok(())
        }
        Some("install") => run_install(&args[1..]),
        Some("list") => run_list(&args[1..]),
        _ => anyhow::bail!(USAGE),
    }
}

// ---------------------------------------------------------------------------
// argument
// ---------------------------------------------------------------------------

fn parse_get_options(args: &[String]) -> Result<bool> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--full" => Ok(true),
        _ => anyhow::bail!("Unknown argument: {}\n{USAGE}", args.join(" ")),
    }
}

/// Arguments for `skills install`.
#[derive(Debug, Default, PartialEq, Eq)]
struct InstallOptions {
    /// `None` = `--agent` omitted (for agents with configuration folders).
    agents: Option<Vec<SkillAgent>>,
    project: Option<PathBuf>,
    force: bool,
}

/// A small reader who receives both `--flag value` and `--flag=value`.
struct Flags<'a> {
    args: &'a [String],
    index: usize,
}

impl<'a> Flags<'a> {
    fn new(args: &'a [String]) -> Self {
        Self { args, index: 0 }
    }

    /// Next `(flag, the value if one was attached with =)`.
    fn next_flag(&mut self) -> Option<(&'a str, Option<&'a str>)> {
        let argument = self.args.get(self.index)?.as_str();
        self.index += 1;
        Some(match argument.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (argument, None),
        })
    }

    /// Flag value (next argument if not specified in `=`).
    fn value(&mut self, flag: &str, inline: Option<&'a str>) -> Result<&'a str> {
        if let Some(value) = inline {
            return Ok(value);
        }
        let value = self
            .args
            .get(self.index)
            .with_context(|| format!("Missing value for {flag}\n{USAGE}"))?;
        self.index += 1;
        Ok(value.as_str())
    }
}

fn parse_install_options(args: &[String]) -> Result<InstallOptions> {
    let mut options = InstallOptions::default();
    let mut flags = Flags::new(args);
    while let Some((flag, inline)) = flags.next_flag() {
        match flag {
            "--agent" => {
                let value = flags.value(flag, inline)?;
                let agents = agent_skills::parse_agents(value).with_context(|| {
                    format!("--agent is claude / codex / all (I don't know {value})")
                })?;
                options.agents = Some(agents);
            }
            "--project" => options.project = Some(PathBuf::from(flags.value(flag, inline)?)),
            "--force" if inline.is_none() => options.force = true,
            _ => anyhow::bail!("Unknown argument: {flag}\n{USAGE}"),
        }
    }
    Ok(options)
}

fn parse_list_options(args: &[String]) -> Result<Option<PathBuf>> {
    let mut project = None;
    let mut flags = Flags::new(args);
    while let Some((flag, inline)) = flags.next_flag() {
        match flag {
            "--project" => project = Some(PathBuf::from(flags.value(flag, inline)?)),
            _ => anyhow::bail!("Unknown argument: {flag}\n{USAGE}"),
        }
    }
    Ok(project)
}

/// Make the relative path absolute based on the current folder (so that it points to the same location for both display and writing).
fn absolute_directory(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("I don't know the current directory")?
            .join(path)
    };
    anyhow::ensure!(
        absolute.is_dir(),
        "Folder does not exist: {}",
        absolute.display()
    );
    Ok(paths::canonicalize_or_keep(&absolute))
}

fn home() -> Result<PathBuf> {
    agent_skills::default_home().context("I don't know my home directory")
}

// ---------------------------------------------------------------------------
// install
// ---------------------------------------------------------------------------

/// Result of installation in one place.
#[derive(Debug, PartialEq, Eq)]
struct InstallReport {
    agent: SkillAgent,
    path: PathBuf,
    outcome: InstallOutcome,
}

/// Place the entrance SKILL.md for each storage area. Home is an argument (test passes a temporary directory).
fn install(
    home: &Path,
    options: &InstallOptions,
    project: Option<&Path>,
    desired: &str,
) -> Result<Vec<InstallReport>> {
    let agents = options
        .agents
        .clone()
        .unwrap_or_else(|| agent_skills::default_agents(home));
    agents
        .into_iter()
        .map(|agent| {
            let skills_dir = match project {
                Some(project) => agent.project_skills_dir(project),
                None => agent.user_skills_dir(home),
            };
            let path = agent_skills::stub_path(&skills_dir);
            let outcome = agent_skills::install_stub(&path, desired, options.force)?;
            Ok(InstallReport {
                agent,
                path,
                outcome,
            })
        })
        .collect()
}

fn run_install(args: &[String]) -> Result<()> {
    let options = parse_install_options(args)?;
    let home = home()?;
    let project = options
        .project
        .as_deref()
        .map(absolute_directory)
        .transpose()?;
    let desired = agent_skills::stub_skill_md(&cli_shim::current_binary()?);
    let reports = install(&home, &options, project.as_deref(), &desired)?;
    let mut refused = 0;
    for report in &reports {
        let label = report.agent.label();
        let path = agent_skills::display_path(&report.path, &home);
        match report.outcome {
            InstallOutcome::Created => println!("{label}: Placed {path}"),
            InstallOutcome::Replaced(state) => {
                println!("{label}: Overwritten {path} ({})", state_text(state))
            }
            InstallOutcome::Unchanged => println!("{label}: Latest {path}"),
            InstallOutcome::Refused(state) => {
                refused += 1;
                eprintln!(
                    "{label}: I didn't write it because there is SKILL.md with different contents {path} ({})",
                    state_text(state)
                );
            }
        }
    }
    anyhow::ensure!(
        refused == 0,
        "If you want to overwrite it, please run it again with --force"
    );
    Ok(())
}

/// Explanation of the state used to determine overwriting (`Missing` / `Current` does not refer to overwriting).
fn state_text(state: StubState) -> &'static str {
    match state {
        StubState::Outdated => "Old version written by mycoder",
        StubState::Foreign => "Not written by mycoder",
        StubState::Missing => "None",
        StubState::Current => "latest",
    }
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

fn run_list(args: &[String]) -> Result<()> {
    let project = match parse_list_options(args)? {
        Some(project) => absolute_directory(&project)?,
        None => std::env::current_dir().context("I don't know the current directory")?,
    };
    let home = home()?;
    let desired = agent_skills::stub_skill_md(&cli_shim::current_binary()?);
    let roots = agent_skills::skill_roots(&home, Some(&project));
    let scan = agent_skills::scan(&roots);
    if scan.skills.is_empty() {
        println!("skill was not found. Locations searched:");
        for root in &roots {
            println!("  {}", agent_skills::display_path(&root.path, &home));
        }
    } else {
        print!("{}", format_list(&scan, &home, &desired));
    }
    for skipped in &scan.skipped {
        eprintln!(
            "I removed it from the list because I can't read it: {} ({})",
            agent_skills::display_path(&skipped.path, &home),
            skipped.reason
        );
    }
    Ok(())
}

/// "Which agents read" the list for CLI.
fn scope_label(scope: SkillScope) -> &'static str {
    match scope {
        SkillScope::ClaudeUser => "Claude Code",
        SkillScope::CodexUser => "Codex",
        SkillScope::SharedUser => "Common (~/.agents)",
        SkillScope::ClaudeProject => "Claude Code·Project",
        SkillScope::SharedProject => "Common/Project",
    }
}

/// 1 skill = 3 rows (Name (Agent)/Description/Location). Add whether it is the latest to skill of mycoder.
fn format_list(scan: &SkillScan, home: &Path, desired: &str) -> String {
    let mut out = String::new();
    for skill in &scan.skills {
        let note = if skill.name == agent_skills::MYCODER_SKILL_NAME {
            match agent_skills::read_stub_state(&skill.path, desired) {
                Ok(StubState::Current) => "· Latest".to_string(),
                Ok(StubState::Outdated) => {
                    "· Old version (updated with `mycoder skills install --force`)".to_string()
                }
                Ok(StubState::Foreign) => "· Not written by mycoder".to_string(),
                Ok(StubState::Missing) => String::new(),
                Err(error) => format!("· Unable to read ({error})"),
            }
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{} ({}) {note}\n {}\n {}\n",
            skill.name,
            scope_label(skill.scope),
            skill.description,
            agent_skills::display_path(&skill.path, home)
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// get (text with usage appropriate to the edition)
// ---------------------------------------------------------------------------

/// Meaning of phase. If you add phase which covers `match`, the build will not pass until you write it here.
fn phase_meaning(phase: TaskPhase) -> &'static str {
    match phase {
        TaskPhase::Planned => "I just created it (the agent is not running yet)",
        TaskPhase::Working => "agent working",
        TaskPhase::Blocked => "Waiting for approval/questions (requires human judgment)",
        TaskPhase::ReviewReady => "Turn completed, waiting for review",
        TaskPhase::ChangesRequested => "A conflict was found in review and I was asked to fix it.",
        TaskPhase::MergeReady => "Conflict Radar is clean. Human Integrate waiting",
        TaskPhase::Integrating => "Integrating (human presses Integrate)",
        TaskPhase::Integrated => "Integrated",
        TaskPhase::Failed => "Failures (including preparation script failures)",
        TaskPhase::Archived => "Exit (worktree remains on disk)",
    }
}

/// One line of command list (`mycodercli fleet <name> <arguments>` + required GUI/human operation mark + gist).
fn fleet_command_line(command: &crate::fleet::FleetCommand) -> String {
    let mut marks = String::new();
    if command.needs_gui {
        marks.push_str("(requires GUI)");
    }
    if command.human_only {
        marks.push_str("(human action; agents do not run this)");
    }
    format!(
        "- `mycodercli fleet {} {}`{marks} — {}\n",
        command.name, command.arguments, command.summary
    )
}

/// Render each MCP tool as one line `name(required, optional?) — description` (from the same definitions as `tools/list`).
fn mcp_tool_lines() -> Vec<String> {
    let schemas = crate::mcp::tool_schemas();
    let Some(tools) = schemas.as_array() else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?;
            let description = tool.get("description")?.as_str()?;
            let schema = tool.get("inputSchema");
            let required: Vec<&str> = schema
                .and_then(|schema| schema.get("required"))
                .and_then(Value::as_array)
                .map(|values| values.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let parameters: Vec<String> = schema
                .and_then(|schema| schema.get("properties"))
                .and_then(Value::as_object)
                .map(|properties| {
                    properties
                        .keys()
                        .map(|key| {
                            if required.contains(&key.as_str()) {
                                key.clone()
                            } else {
                                format!("{key}?")
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let human_only = if name == "fleet_integrate_task" {
                "(human action; agents do not call this)"
            } else {
                ""
            };
            Some(format!(
                "- `{name}({})`{human_only} — {description}",
                parameters.join(", ")
            ))
        })
        .collect()
}

/// Body of `mycoder skills get [--full]`. `binary` = entity of mycoder that is issuing this text.
fn guide(full: bool, binary: &Path) -> String {
    let binary = binary.display();
    let version = env!("CARGO_PKG_VERSION");
    let mut out = String::new();
    out.push_str(&format!(
        "# mycoder usage (for agents)

mycoder {version} · This text is generated by {binary} from the implementation of this version.
The contents change when the version changes, so read this every time instead of memorizing it. Do not invent commands or flags that are not listed here.
{more}

## How to invoke

Examples use `mycodercli`. If the `mycodercli` command is unavailable, replace it with `\"{binary}\"` (`mycodercli fleet list .` and `\"{binary}\" fleet list .` are equivalent).

## mycoder and Fleet

- mycoder is an editor with **Fleet**, which runs multiple agents in parallel in a single repository.
- **Task** = one request = one `task/*` branch = one linked worktree. Progress (phase) is held in the ledger.
- **Integration target** = the main worktree. Only a human writes to it, via Integrate.
- **Captain** = an appointed thread that divides goals into Tasks and directs the work (it does not write code).

## Rules to follow

- **Integrate is pressed by a human.** Do not run `mycodercli fleet integrate` or MCP `fleet_integrate_task`. You may use `mycodercli fleet review` to reach merge_ready and ask a human to Integrate.
- Do not answer on behalf of a human when approval is pending (tool permissions).
- Do not delete a Task's worktree or branch (`git worktree remove` / `git branch -D`). Cleanup is done by a human from the Task card's ⋯ menu.
- To create a Task, use `mycodercli fleet create`, not `git worktree add` (a worktree not in the ledger does not appear in Fleet).
- Do not change settings with `mycodercli config set` unless asked.
- When acting as Captain, do not write code or edit files yourself (only instructions and direction).

## Addressing a Task (`<task>`)

- id (the `id` from `mycodercli fleet create`) or `id:<id>`
- `branch:<branch>` (`task/` may be omitted) or `name:<name>` (exact Task name)
- `active` = the Task currently selected in the GUI (requires GUI)
- Without a prefix, search id → branch → name. Branches and names are searched only among Tasks in the current repository. If the result is not unique, list the candidates and fail.
- The integration target (main) can only be selected by id.

## Common flow

1. Read the current state: `mycodercli fleet list .` and `mycodercli fleet digest <task>`
2. Create a Task: `mycodercli fleet create . \"<name>\"` (use the `id` from the JSON output, or the name to refer to the Task later)
3. Start an agent: `mycodercli fleet spawn-agent <task> [agent] [prompt...]` (requires GUI)
4. Wait: `mycodercli fleet wait <task> review_ready` (phase) or `mycodercli fleet wait <task> idle` (activity)
5. Review: run `mycodercli fleet review <task>` in the integration target (the main worktree); if it becomes merge_ready, ask a human to Integrate

- Your own Task (the current worktree) can be addressed by branch: `mycodercli fleet status \"branch:$(git branch --show-current)\" review_ready \"<summary>\"`
- mycoder sets working / blocked / review_ready automatically for agents running in the GUI. To report anything else, use `mycodercli fleet status <task> <phase> \"<summary>\"`

## Commands

",
        more = if full {
            "(`--full`: with details for every command)"
        } else {
            "Details of all commands: `mycodercli skills get --full`."
        },
    ));
    for command in FLEET_COMMANDS {
        out.push_str(&fleet_command_line(command));
    }
    for command in TERMINAL_COMMANDS {
        out.push_str(&format!(
            "- `mycodercli terminal {} {}`(Key GUI) — {}\n",
            command.name, command.arguments, command.summary
        ));
    }
    out.push_str(&format!(
        "- `mycodercli {open}` — open a file or folder in the running mycoder (`:<line>` jumps to that line; with no arguments it just brings the window to the front)
- `mycodercli {diff}` — open a diff of two files in a diff tab of the running mycoder (requires GUI)
- `mycodercli skills get [--full]` — this text
- `mycodercli mcp [root]` — MCP server (stdio; tools are shown with `--full`)

(requires GUI) = fails if mycoder is not running. `[optional]` `<required>`. Only arguments followed by `...` join the remaining arguments into one, separated by spaces.
All others (such as `[title]` and `[summary]`) are single arguments; quote them if they contain spaces.

## Output and failures

- fleet results are formatted JSON on stdout. Main Task fields: `id` `root` `branch` `title` `phase` `result_summary` `depends_on` `parent` (the id of the Task this one was split from)
- On failure, print the reason to stderr and exit with code 1
",
        open = crate::cli::OPEN_ARGUMENTS,
        diff = crate::cli::DIFF_ARGUMENTS,
    ));
    if !full {
        return out;
    }

    out.push_str("\n## phase (ledger progress)\n\n");
    for phase in TaskPhase::ALL {
        out.push_str(&format!(
            "- `{}` — {}\n",
            phase.as_str(),
            phase_meaning(phase)
        ));
    }
    out.push_str(
        "\nFlow: planned → working ⇄ blocked → review_ready → merge_ready → integrating → integrated.\
         If review finds a conflict, the Task returns to changes_requested → working.\n",
    );
    out.push_str(&format!(
        "\n## activity (current GUI state; wait with `mycodercli fleet wait`)\n\n{}\n\n\
         If a Task has several threads, judge it by the one needing the most attention (blocked > working > done/interrupted > idle).\
         Waiting on activity only works while the GUI has the Task open.\n",
        ACTIVITIES
            .iter()
            .map(|activity| format!("`{activity}`"))
            .collect::<Vec<_>>()
            .join(" / ")
    ));
    out.push_str(
        "
## Notes on individual commands

- `create`: omitting root uses the current folder (branches from its HEAD); omitting title uses `Task`. If `.mycoder/worktree-setup.sh` exists, it runs once right after creation; a failure sets the phase to `failed`
- `list`: only Tasks in root's repository (the same list whether run from the integration target or a Task worktree)
- `review` / `integrate`: omitting `[integration-root]` treats the current folder as the integration target. When running inside a Task worktree, pass the path to the integration target (the main worktree)
- `wait` / `wait-deps`: fails after the timeout (600 seconds by default). If the value can be read as a phase it waits on the phase, otherwise on activity
- `digest`: if the GUI does not have the Task open, return only the ledger fields (phase, result_summary, etc.) and put the reason in `gui`
- `send`: fails if the Task is not open in the GUI (run `spawn-agent` first)
- `events`: remember the last returned `id` and read only changes next time with `mycodercli fleet events <id>`

## Terminal (`mycodercli terminal ...`)

- Targets are terminals in the GUI's bottom dock, terminals in editor-area tabs, and terminals placed on Fleet Task cards (`place` = `dock` / `editor` / `task`). `<terminal>` is the `handle` from `mycodercli terminal list` (`t<number>`) or `active` (the frontmost terminal in the bottom dock of the selected project)
- Handles are valid only while the GUI is running. After restarting the GUI or closing a terminal, get new ones with `list`
- `read` reads the current screen (regardless of where a human has scrolled back). Read before sending to see what the terminal is waiting for
- `send` only works when the GUI setting \"Send terminal input from CLI\" is on (off by default). It fails when off, so ask a human. Everything after `--` is sent as text
- `wait` waits until output stops. A terminal whose shell has exited returns immediately (`exited: true`)
",
    );
    out.push_str(
        "\n## MCP server\n\n`mycodercli mcp [root]` is a stdio MCP server (JSON-RPC separated by newlines). Omitting root uses the current folder.\
         Registering it with an agent is done by a human in settings. Tools (`?` = optional):\n\n",
    );
    for line in mcp_tool_lines() {
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str(&format!(
        "
## Other commands

- `mycodercli <{passthrough}> ...` is the same as `\"{binary}\" <same arguments> ...`
- `mycodercli config list` / `mycodercli config get <key>` / `mycodercli config set <key> <value>` — read and write settings (settings.json)
- `mycodercli skills install [--agent claude|codex|all] [--project <dir>] [--force]` — install the entry-point SKILL.md (a file with different content is overwritten only with `--force`)
- `mycodercli skills list [--project <dir>]` — list discovered skills (`~/.claude/skills` `~/.codex/skills` `~/.agents/skills` and the project's `.claude/skills` `.agents/skills`)
- For humans (not used by agents): `\"{binary}\" install-cli` / `uninstall-cli` (installing `mycodercli`)
",
        passthrough = cli_shim::PASSTHROUGH_SUBCOMMANDS.join("|"),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINARY: &str = "/Applications/mycoder.app/Contents/MacOS/mycoder";

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    /// Temporary home for each test. **Do not touch the real `~/.claude` / `~/.codex`**.
    fn scratch_home(tag: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("mycoder_skills_cli_{}_{}", tag, std::process::id()));
        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("You can erase what's left from last time.");
        }
        std::fs::create_dir_all(&directory).expect("You can create a temporary home");
        directory
    }

    #[test]
    fn guide_lists_every_real_command_and_the_human_gate() {
        let short = guide(false, Path::new(BINARY));
        for command in FLEET_COMMANDS {
            assert!(
                short.contains(&format!(
                    "mycodercli fleet {} {}",
                    command.name, command.arguments
                )),
                "{} is not in the text",
                command.name
            );
        }
        assert!(short.contains("**Integrate is pressed by a human.**"));
        assert!(
            short.contains("`mycodercli fleet integrate <task> [integration-root]`(human action")
        );
        for command in TERMINAL_COMMANDS {
            assert!(
                short.contains(&format!(
                    "mycodercli terminal {} {}",
                    command.name, command.arguments
                )),
                "terminal {} is not in the text",
                command.name
            );
        }
        assert!(short.contains(&format!("mycodercli {}", crate::cli::DIFF_ARGUMENTS)));
        assert!(short.contains("## Addressing a Task"));
        assert!(short.contains(&format!("mycoder {}", env!("CARGO_PKG_VERSION"))));
        assert!(short.contains(BINARY));
        // The short version does not include details.
        assert!(!short.contains("## phase"));
    }

    #[test]
    fn full_guide_covers_phases_activities_and_mcp_tools() {
        let full = guide(true, Path::new(BINARY));
        assert!(full.starts_with("# mycoder usage"));
        for phase in TaskPhase::ALL {
            assert!(full.contains(&format!("`{}`", phase.as_str())));
        }
        for activity in ACTIVITIES {
            assert!(full.contains(&format!("`{activity}`")));
        }
        let schemas = crate::mcp::tool_schemas();
        let tools = schemas.as_array().expect("tool list is an array");
        assert_eq!(mcp_tool_lines().len(), tools.len());
        for tool in tools {
            let name = tool["name"].as_str().expect("name");
            assert!(
                full.contains(&format!("`{name}(")),
                "{name} is not in the text"
            );
        }
        // Argument order follows serde_json's Map order (depends on features), so check only the contents.
        let update = full
            .lines()
            .find(|line| line.starts_with("- `fleet_update_task("))
            .expect("line for fleet_update_task exists");
        for parameter in ["task_id", "phase", "summary?"] {
            assert!(update.contains(parameter), "{update}");
        }
        assert!(full.contains("`fleet_integrate_task(task_id)`(human action"));
        for subcommand in cli_shim::PASSTHROUGH_SUBCOMMANDS {
            assert!(full.contains(subcommand));
        }
    }

    #[test]
    fn install_options_accept_both_flag_forms_and_reject_unknown_ones() {
        assert_eq!(
            parse_install_options(&strings(&[
                "--agent",
                "all",
                "--project",
                "/work",
                "--force"
            ]))
            .expect("Can read"),
            InstallOptions {
                agents: Some(SkillAgent::ALL.to_vec()),
                project: Some(PathBuf::from("/work")),
                force: true,
            }
        );
        assert_eq!(
            parse_install_options(&strings(&["--agent=codex"]))
                .expect("Can read")
                .agents,
            Some(vec![SkillAgent::Codex])
        );
        assert!(parse_install_options(&strings(&["--agent", "cursor"])).is_err());
        assert!(parse_install_options(&strings(&["--agent"])).is_err());
        assert!(parse_install_options(&strings(&["--global"])).is_err());
        assert!(parse_get_options(&strings(&["--full"])).expect("Can read"));
        assert!(parse_get_options(&strings(&["--json"])).is_err());
        assert_eq!(
            parse_list_options(&strings(&["--project=/work"])).expect("Can read"),
            Some(PathBuf::from("/work"))
        );
    }

    #[test]
    fn install_into_a_scratch_home_then_refuses_changed_files() {
        let home = scratch_home("install");
        let desired = agent_skills::stub_skill_md(Path::new(BINARY));
        let options = InstallOptions {
            agents: Some(SkillAgent::ALL.to_vec()),
            ..InstallOptions::default()
        };
        let reports = install(&home, &options, None, &desired).expect("Can be placed");
        let claude = home.join(".claude/skills/mycoder/SKILL.md");
        let codex = home.join(".codex/skills/mycoder/SKILL.md");
        assert_eq!(
            reports,
            vec![
                InstallReport {
                    agent: SkillAgent::ClaudeCode,
                    path: claude.clone(),
                    outcome: InstallOutcome::Created,
                },
                InstallReport {
                    agent: SkillAgent::Codex,
                    path: codex.clone(),
                    outcome: InstallOutcome::Created,
                },
            ]
        );
        assert_eq!(std::fs::read_to_string(&codex).expect("Can read"), desired);

        // Keep edited files unless --force is given.
        std::fs::write(
            &claude,
            "---\nname: mycoder\ndescription: Hand-written\n---\n",
        )
        .expect("I can write");
        let again = install(&home, &options, None, &desired).expect("Can read");
        assert_eq!(
            again[0].outcome,
            InstallOutcome::Refused(StubState::Foreign)
        );
        assert_eq!(again[1].outcome, InstallOutcome::Unchanged);
        let forced = InstallOptions {
            force: true,
            ..options
        };
        let replaced = install(&home, &forced, None, &desired).expect("Can be overwritten");
        assert_eq!(
            replaced[0].outcome,
            InstallOutcome::Replaced(StubState::Foreign)
        );
        assert_eq!(std::fs::read_to_string(&claude).expect("Can read"), desired);

        // With --project, Claude Code uses `.claude/skills` and Codex uses `.agents/skills`.
        let project = home.join("repo");
        std::fs::create_dir_all(&project).expect("I can make it");
        let in_project = install(&home, &forced, Some(&project), &desired).expect("Can be placed");
        assert_eq!(
            in_project[0].path,
            project.join(".claude/skills/mycoder/SKILL.md")
        );
        assert_eq!(
            in_project[1].path,
            project.join(".agents/skills/mycoder/SKILL.md")
        );

        // The list marks whether a mycoder skill is up to date.
        let scan = agent_skills::scan(&agent_skills::skill_roots(&home, Some(&project)));
        let listed = format_list(&scan, &home, &desired);
        assert!(listed.contains("mycoder (Claude Code) · Latest"));
        assert!(listed.contains("mycoder (Common/Project) · Latest"));
        std::fs::write(
            &codex,
            agent_skills::stub_skill_md(Path::new("/old/mycoder")),
        )
        .expect("I can write");
        let scan = agent_skills::scan(&agent_skills::skill_roots(&home, None));
        assert!(format_list(&scan, &home, &desired).contains("mycoder (Codex) · Old version"));
        std::fs::remove_dir_all(&home).expect("cleanup will be");
    }
}
