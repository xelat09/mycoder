//! agent_skills — Distribution and listing of skill (`SKILL.md`) read by agents (Claude Code / Codex).
//!
//! **Distribute only the entrance**: Write in the agent's skill space when to use mycoder
//! A thin `SKILL.md` (stub) that only tells you how to use it by running `mycoder skills get`. command and
//! The flag description is issued by the running mycoder from its version implementation (`crates/mycoder/src/skills.rs`).
//! If you write the usage instructions in the file where you placed it, when you update mycoder, only the side where you placed it will remain as old.
//!
//! Methodology source: `skill-stubs/`·`skills/orca-cli/SKILL.md`· from stablyai/orca@646e9a5
//! `docs/site/content/docs/cli/skills.mdx` (MIT). “CLI will print out the text that matches the edition, and will only place it at the entrance.”
//! I borrowed only the form, and wrote the text, location, and overwriting judgment independently according to CLI of mycoder.
//!
//! It is used from both GUI (section Skills on the setting screen) and CLI (`mycoder skills …`), so it does not depend on GPUI.
//! **The home directory is received as an argument** (because the test does not touch the real `~/.claude` / `~/.codex`).
//! The home of the actual environment is subtracted by [`default_home`].

use anyhow::{Context as _, Result};
use serde::Deserialize;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Name of skill in mycoder (folder name of storage = `name` in matter).
pub const MYCODER_SKILL_NAME: &str = "mycoder";

/// Version of the format stub. **If you change the wording of stub, raise it by one** — The old stub included is
/// It will say "There is an update" (you can notice it just by comparing the contents, but if you have the version you can say it's old).
pub const STUB_REVISION: u32 = 1;

/// Body file name of skill.
pub const SKILL_FILE_NAME: &str = "SKILL.md";

/// Sign of stub written by mycoder (HTML comment, not interfering with the main text read by the agent).
/// `SKILL.md` without this is written by a person or another tool = it will not be overwritten from the settings screen.
const STUB_MARKER: &str = "mycoder-skill-stub:";

/// front Upper limit for reading from the beginning to read matter. Don't read the main text (some of which are long instructions).
const FRONT_MATTER_READ_LIMIT: u64 = 64 * 1024;

/// Depth of diving into folders without `SKILL.md`. 1 = Up to one more level directly below the storage area
/// (Codex's bundle skill is in `~/.codex/skills/.system/<name>/SKILL.md`).
const NESTED_SCAN_DEPTH: usize = 1;

/// Real environment home (`paths::home_dir`). Tests do not use this and pass a temporary directory.
pub fn default_home() -> Option<PathBuf> {
    paths::home_dir()
}

// ---------------------------------------------------------------------------
// agent and storage
// ---------------------------------------------------------------------------

/// The agent to which mycoder's skill is placed (`--agent` of CLI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkillAgent {
    ClaudeCode,
    Codex,
}

impl SkillAgent {
    pub const ALL: [SkillAgent; 2] = [SkillAgent::ClaudeCode, SkillAgent::Codex];

    /// Value of `--agent`.
    pub fn id(self) -> &'static str {
        match self {
            SkillAgent::ClaudeCode => "claude",
            SkillAgent::Codex => "codex",
        }
    }

    /// Display name (do not translate as it is the product name).
    pub fn label(self) -> &'static str {
        match self {
            SkillAgent::ClaudeCode => "Claude Code",
            SkillAgent::Codex => "Codex",
        }
    }

    /// Agent configuration folder (`~/.claude`/`~/.codex`). If it exists, it is assumed that this agent is being used.
    fn config_dir(self, home: &Path) -> PathBuf {
        match self {
            SkillAgent::ClaudeCode => home.join(".claude"),
            SkillAgent::Codex => home.join(".codex"),
        }
    }

    /// skill storage area for all users (`~/.claude/skills` / `~/.codex/skills`).
    pub fn user_skills_dir(self, home: &Path) -> PathBuf {
        self.config_dir(home).join("skills")
    }

    /// skill storage area for the project. Claude Code is `<project>/.claude/skills`. Codex is the repository
    /// Read `<project>/.agents/skills` (confirmed with root solution of `ext/skills` of openai/codex).
    pub fn project_skills_dir(self, project: &Path) -> PathBuf {
        match self {
            SkillAgent::ClaudeCode => project.join(".claude").join("skills"),
            SkillAgent::Codex => shared_skills_dir(project),
        }
    }
}

/// Common location for agents (`<base>/.agents/skills`). Both under Home and under Projects.
fn shared_skills_dir(base: &Path) -> PathBuf {
    base.join(".agents").join("skills")
}

/// Solve `--agent claude|codex|all`. The unknown value is `None`.
pub fn parse_agents(value: &str) -> Option<Vec<SkillAgent>> {
    if value == "all" {
        return Some(SkillAgent::ALL.to_vec());
    }
    SkillAgent::ALL
        .into_iter()
        .find(|agent| agent.id() == value)
        .map(|agent| vec![agent])
}

/// If you omit `--agent` (and the buttons on the settings screen), put it in: Agent where the settings folder is located.
/// If there is none, Claude Code (default partner of AI function of mycoder).
pub fn default_agents(home: &Path) -> Vec<SkillAgent> {
    let detected: Vec<SkillAgent> = SkillAgent::ALL
        .into_iter()
        .filter(|agent| agent.config_dir(home).is_dir())
        .collect();
    if detected.is_empty() {
        vec![SkillAgent::ClaudeCode]
    } else {
        detected
    }
}

/// skill mycoder's skill (`<skills>/mycoder/SKILL.md`) in the storage area.
pub fn stub_path(skills_dir: &Path) -> PathBuf {
    skills_dir.join(MYCODER_SKILL_NAME).join(SKILL_FILE_NAME)
}

/// The type of place to scan in the list (= "which agent reads the list").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkillScope {
    /// `~/.claude/skills`
    ClaudeUser,
    /// `~/.codex/skills`
    CodexUser,
    /// `~/.agents/skills` (Common location for agents. Read by Codex etc.)
    SharedUser,
    /// `<project>/.claude/skills`
    ClaudeProject,
    /// `<project>/.agents/skills`
    SharedProject,
}

impl SkillScope {
    /// Name for machine (output/test of CLI).
    pub fn id(self) -> &'static str {
        match self {
            SkillScope::ClaudeUser => "claude",
            SkillScope::CodexUser => "codex",
            SkillScope::SharedUser => "agents",
            SkillScope::ClaudeProject => "project-claude",
            SkillScope::SharedProject => "project-agents",
        }
    }

    /// Is it a place under the project?
    pub fn is_project(self) -> bool {
        matches!(self, SkillScope::ClaudeProject | SkillScope::SharedProject)
    }
}

/// One place to scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRoot {
    pub scope: SkillScope,
    pub path: PathBuf,
}

/// The list to be scanned. Sort = display order (all users → projects).
pub fn skill_roots(home: &Path, project: Option<&Path>) -> Vec<SkillRoot> {
    let mut roots = vec![
        SkillRoot {
            scope: SkillScope::ClaudeUser,
            path: SkillAgent::ClaudeCode.user_skills_dir(home),
        },
        SkillRoot {
            scope: SkillScope::CodexUser,
            path: SkillAgent::Codex.user_skills_dir(home),
        },
        SkillRoot {
            scope: SkillScope::SharedUser,
            path: shared_skills_dir(home),
        },
    ];
    if let Some(project) = project {
        let project_roots = [
            (
                SkillScope::ClaudeProject,
                SkillAgent::ClaudeCode.project_skills_dir(project),
            ),
            (SkillScope::SharedProject, shared_skills_dir(project)),
        ];
        for (scope, path) in project_roots {
            // If you open the home itself as a project, you will end up counting the same location twice.
            if roots.iter().all(|root| root.path != path) {
                roots.push(SkillRoot { scope, path });
            }
        }
    }
    roots
}

// ---------------------------------------------------------------------------
// Scanning (`mycoder skills list` and list of setting screens)
// ---------------------------------------------------------------------------

/// Found skill 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    /// Spaces and newlines are collapsed into a single space.
    pub description: String,
    /// Path of `SKILL.md`.
    pub path: PathBuf,
    pub scope: SkillScope,
}

/// What was removed from the list (unreadable/front matter is broken) and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedSkill {
    pub path: PathBuf,
    pub reason: String,
}

/// Scan result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillScan {
    pub skills: Vec<SkillEntry>,
    pub skipped: Vec<SkippedSkill>,
}

/// Scan the storage area in order. Count `<root>/<name>/SKILL.md` as one skill, without `SKILL.md`
/// The folder goes down to [`NESTED_SCAN_DEPTH`] level. Broken front matter to `skipped` without dropping it
/// (It's someone else's place, so one broken file doesn't stop the entire list).
pub fn scan(roots: &[SkillRoot]) -> SkillScan {
    let mut result = SkillScan::default();
    for root in roots {
        scan_directory(&root.path, root.scope, 0, &mut result);
    }
    result
}

fn scan_directory(directory: &Path, scope: SkillScope, depth: usize, result: &mut SkillScan) {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        // It is normal that there is no place to store it (you are not using that agent).
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            result.skipped.push(SkippedSkill {
                path: directory.to_path_buf(),
                reason: error.to_string(),
            });
            return;
        }
    };
    // `is_dir` looks beyond the symbolic link = skill placed in the link is also counted.
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    children.sort();
    for child in children {
        let skill_file = child.join(SKILL_FILE_NAME);
        if skill_file.is_file() {
            match read_skill(&skill_file, &child) {
                Ok((name, description)) => result.skills.push(SkillEntry {
                    name,
                    description,
                    path: skill_file,
                    scope,
                }),
                Err(reason) => result.skipped.push(SkippedSkill {
                    path: skill_file,
                    reason,
                }),
            }
        } else if depth < NESTED_SCAN_DEPTH {
            scan_directory(&child, scope, depth + 1, result);
        }
    }
}

/// Read name and description from one `SKILL.md`. If `name` does not exist, replace it with the folder name (handled the same as Codex).
fn read_skill(skill_file: &Path, directory: &Path) -> Result<(String, String), String> {
    let text = read_head(skill_file).map_err(|error| error.to_string())?;
    let front_matter = parse_front_matter(&text).map_err(|error| error.to_string())?;
    let name = front_matter.name.unwrap_or_else(|| {
        directory
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    Ok((name, front_matter.description))
}

/// Read only the first [`FRONT_MATTER_READ_LIMIT`] bytes (UTF-8, which is cut off in the middle, is used as a replacement character).
fn read_head(path: &Path) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(FRONT_MATTER_READ_LIMIT)
        .read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// ---------------------------------------------------------------------------
// front matter
// ---------------------------------------------------------------------------

/// Among `SKILL.md`'s front matter, what is required for the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatter {
    /// If not, `None` (replace with folder name in list).
    pub name: Option<String>,
    /// Spaces and newlines are collapsed into a single space.
    pub description: String,
}

/// Why can't front matter be read?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontMatterError {
    /// The first line is not `---`.
    Missing,
    /// There is no closing `---`.
    Unclosed,
    /// Cannot be read as YAML (including type differences).
    Invalid(String),
    /// `description` is missing/empty.
    NoDescription,
}

impl std::fmt::Display for FrontMatterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrontMatterError::Missing => {
                write!(formatter, "front matter (leading ---) is missing")
            }
            FrontMatterError::Unclosed => {
                write!(formatter, "front matter closing (---) is missing")
            }
            FrontMatterError::Invalid(detail) => {
                write!(formatter, "front matter cannot be read as YAML: {detail}")
            }
            FrontMatterError::NoDescription => write!(formatter, "description is missing"),
        }
    }
}

impl std::error::Error for FrontMatterError {}

#[derive(Deserialize)]
struct RawFrontMatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Read `name` / `description` from YAML between `---` and `---` at the beginning.
/// Ignore unknown keys (`license` / `metadata`, etc.).
pub fn parse_front_matter(text: &str) -> Result<FrontMatter, FrontMatterError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(FrontMatterError::Missing);
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return Err(FrontMatterError::Unclosed);
    }
    if yaml.trim().is_empty() {
        return Err(FrontMatterError::NoDescription);
    }
    let raw: RawFrontMatter = serde_yaml_ng::from_str(&yaml)
        .map_err(|error| FrontMatterError::Invalid(error.to_string()))?;
    let description = raw
        .description
        .map(|description| collapse_whitespace(&description))
        .filter(|description| !description.is_empty())
        .ok_or(FrontMatterError::NoDescription)?;
    let name = raw
        .name
        .map(|name| collapse_whitespace(&name))
        .filter(|name| !name.is_empty());
    Ok(FrontMatter { name, description })
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Generation and installation of skill (stub) of mycoder
// ---------------------------------------------------------------------------

/// mycoder's skill's `SKILL.md` full text. `binary` = entity of mycoder that answers `skills get`
/// (`mycoder` is often not found in PATH, so write the absolute path in case `mycodercli` is not found.
/// Same reason why the role prompt is passing the path of the entity).
pub fn stub_skill_md(binary: &Path) -> String {
    format!(
        r#"---
name: {name}
description: mycoder(editor) CLI Operate from.Fleet(Task every worktree A mechanism to run multiple agents in parallel)·Captain·`mycodercli` When it comes to commands,mycoder Use before typing the command.
---

# mycoder

This is just the entrance, not the main text of how to use it. The text is included mycoder according to the edition of CLI issues.
mycoder Before typing the command, run the following and read the output (`mycodercli` If there is no command 2 line):

```sh
mycodercli skills get
"{binary}" skills get
```

Details of all commands `skills get --full`. Do not create commands or flags that are not in the output by memorization or guessing.

<!-- {marker} {revision} -->
"#,
        name = MYCODER_SKILL_NAME,
        binary = binary.display(),
        marker = STUB_MARKER,
        revision = STUB_REVISION,
    )
}

/// The status of skill of mycoder in the storage area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubState {
    /// I haven't put it down yet.
    Missing,
    /// Same as what this mycoder writes.
    Current,
    /// stub was written by mycoder, but the content is different (the version of stub is older/points to another entity of mycoder).
    Outdated,
    /// `SKILL.md` without the mark mycoder (written by a person or another tool).
    Foreign,
}

/// The state is determined from the existing content (if not, `None`) and the content written by this mycoder.
pub fn stub_state(existing: Option<&str>, desired: &str) -> StubState {
    match existing {
        None => StubState::Missing,
        Some(text) if text == desired => StubState::Current,
        Some(text) if text.contains(STUB_MARKER) => StubState::Outdated,
        Some(_) => StubState::Foreign,
    }
}

/// Read `SKILL.md` in the storage area and return the status (if not, [`StubState::Missing`]).
pub fn read_stub_state(path: &Path, desired: &str) -> std::io::Result<StubState> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(stub_state(Some(&text), desired)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(StubState::Missing),
        Err(error) => Err(error),
    }
}

/// Result for [`install_stub`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    /// I placed a new one.
    Created,
    /// Overwritten `SKILL.md` with different contents (with the state before overwriting).
    Replaced(StubState),
    /// The same content already existed (not written).
    Unchanged,
    /// I didn't write it because there is `SKILL.md` with different contents (`force` is missing).
    Refused(StubState),
}

/// Place `desired` in `path`. If there is a file with different contents, overwrite only when `force`
/// (It's caller's job to notify before overwriting: CLI sees `Refused` and guides `--force`).
pub fn install_stub(path: &Path, desired: &str, force: bool) -> Result<InstallOutcome> {
    let state = read_stub_state(path, desired)
        .with_context(|| format!("Can't read {}", path.display()))?;
    match state {
        StubState::Current => return Ok(InstallOutcome::Unchanged),
        StubState::Outdated | StubState::Foreign if !force => {
            return Ok(InstallOutcome::Refused(state))
        }
        StubState::Missing | StubState::Outdated | StubState::Foreign => {}
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Can't create {}", parent.display()))?;
    }
    std::fs::write(path, desired).with_context(|| format!("Cannot write to {}", path.display()))?;
    Ok(if state == StubState::Missing {
        InstallOutcome::Created
    } else {
        InstallOutcome::Replaced(state)
    })
}

/// The status of skill of mycoder for one storage space for all users ("skill of mycoder" line on the setting screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubPlacement {
    pub agent: SkillAgent,
    pub path: PathBuf,
    /// If you couldn't read it, explain why.
    pub state: Result<StubState, String>,
}

/// `agents` What is skill of mycoder in each user's overall location?
pub fn user_stub_placements(
    home: &Path,
    agents: &[SkillAgent],
    desired: &str,
) -> Vec<StubPlacement> {
    agents
        .iter()
        .map(|agent| {
            let path = stub_path(&agent.user_skills_dir(home));
            let state = read_stub_state(&path, desired).map_err(|error| error.to_string());
            StubPlacement {
                agent: *agent,
                path,
                state,
            }
        })
        .collect()
}

/// For display purposes, shorten the path under Home to `~/…`.
pub fn display_path(path: &Path, home: &Path) -> String {
    if home.as_os_str().is_empty() {
        return path.display().to_string();
    }
    match path.strip_prefix(home) {
        Ok(relative) if relative.as_os_str().is_empty() => "~".to_string(),
        Ok(relative) => Path::new("~").join(relative).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Temporary home for each test. **Do not touch the real `~/.claude` / `~/.codex`**.
    /// Separate each test using tag (cargo test are parallel, so if they are shared, they cancel each other out).
    fn scratch_home(tag: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "mycoder_agent_skills_{}_{}",
            tag,
            std::process::id()
        ));
        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("You can erase what's left from last time.");
        }
        std::fs::create_dir_all(&directory).expect("You can create a temporary home");
        directory
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("have parents")).expect("can create folders");
        std::fs::write(path, text).expect("I can write");
    }

    const BINARY: &str = "/Applications/mycoder.app/Contents/MacOS/mycoder";

    #[test]
    fn stub_front_matter_is_valid_and_points_to_skills_get() {
        let stub = stub_skill_md(Path::new(BINARY));
        let front_matter = parse_front_matter(&stub).expect("stub own front matter can be read");
        assert_eq!(front_matter.name.as_deref(), Some(MYCODER_SKILL_NAME));
        assert!(front_matter.description.contains("mycoder"));
        // Must fit within the upper limit of Codex (name 64, description 1024 characters).
        assert!(front_matter.description.chars().count() <= 1024);
        assert!(stub.contains("mycodercli skills get"));
        assert!(stub.contains(&format!("\"{BINARY}\" skills get")));
        assert!(stub.contains(STUB_MARKER));
    }

    #[test]
    fn stub_state_tells_current_outdated_and_foreign_apart() {
        let desired = stub_skill_md(Path::new(BINARY));
        assert_eq!(stub_state(None, &desired), StubState::Missing);
        assert_eq!(stub_state(Some(&desired), &desired), StubState::Current);
        // stub pointing to another entity (dev build) = Made by mycoder but old.
        let other_binary = stub_skill_md(Path::new("/work/target/debug/mycoder"));
        assert_eq!(
            stub_state(Some(&other_binary), &desired),
            StubState::Outdated
        );
        let older_revision = desired.replace(
            &format!("{STUB_MARKER} {STUB_REVISION}"),
            &format!("{STUB_MARKER} 0"),
        );
        assert_eq!(
            stub_state(Some(&older_revision), &desired),
            StubState::Outdated
        );
        let foreign = "---\nname: mycoder\ndescription: Written by hand\n---\n";
        assert_eq!(stub_state(Some(foreign), &desired), StubState::Foreign);
    }

    #[test]
    fn install_creates_keeps_refuses_and_forces() {
        let home = scratch_home("install");
        let path = stub_path(&SkillAgent::ClaudeCode.user_skills_dir(&home));
        let desired = stub_skill_md(Path::new(BINARY));

        assert_eq!(
            install_stub(&path, &desired, false).expect("Can be placed"),
            InstallOutcome::Created
        );
        assert_eq!(std::fs::read_to_string(&path).expect("Can read"), desired);
        assert_eq!(
            install_stub(&path, &desired, false).expect("Can read"),
            InstallOutcome::Unchanged
        );

        // Old stub made by mycoder: Do not write if force does not exist (notify before overwriting).
        let outdated = stub_skill_md(Path::new("/old/mycoder"));
        std::fs::write(&path, &outdated).expect("I can write");
        assert_eq!(
            install_stub(&path, &desired, false).expect("Can read"),
            InstallOutcome::Refused(StubState::Outdated)
        );
        assert_eq!(std::fs::read_to_string(&path).expect("Can read"), outdated);
        assert_eq!(
            install_stub(&path, &desired, true).expect("Can be overwritten"),
            InstallOutcome::Replaced(StubState::Outdated)
        );
        assert_eq!(std::fs::read_to_string(&path).expect("Can read"), desired);

        // SKILL.md written by someone will also be left if there is no force.
        let foreign = "---\nname: mycoder\ndescription: Handwritten\n---\n text\n";
        std::fs::write(&path, foreign).expect("I can write");
        assert_eq!(
            install_stub(&path, &desired, false).expect("Can read"),
            InstallOutcome::Refused(StubState::Foreign)
        );
        assert_eq!(std::fs::read_to_string(&path).expect("Can read"), foreign);

        std::fs::remove_dir_all(&home).expect("cleanup will be");
    }

    #[test]
    fn placements_report_each_agent_state() {
        let home = scratch_home("placements");
        let desired = stub_skill_md(Path::new(BINARY));
        let claude = stub_path(&SkillAgent::ClaudeCode.user_skills_dir(&home));
        write(&claude, &desired);
        let placements = user_stub_placements(&home, &SkillAgent::ALL, &desired);
        assert_eq!(placements.len(), 2);
        assert_eq!(placements[0].agent, SkillAgent::ClaudeCode);
        assert_eq!(placements[0].path, claude);
        assert_eq!(placements[0].state, Ok(StubState::Current));
        assert_eq!(placements[1].agent, SkillAgent::Codex);
        assert_eq!(placements[1].state, Ok(StubState::Missing));
        std::fs::remove_dir_all(&home).expect("cleanup will be");
    }

    #[test]
    fn scan_reads_front_matter_and_skips_broken_ones() {
        let home = scratch_home("scan");
        let project = home.join("work").join("repo");
        write(
            &home.join(".claude/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: >-\n Wrapped\n Description\nlicense: MIT\n---\n# Body\n",
        );
        // Corrupted as YAML.
        write(
            &home.join(".claude/skills/broken/SKILL.md"),
            "---\nname: [unclosed\ndescription: x\n---\n",
        );
        // There is no closure.
        write(
            &home.join(".claude/skills/unclosed/SKILL.md"),
            "---\nname: unclosed\ndescription: x\n",
        );
        // Folders without SKILL.md are not counted.
        std::fs::create_dir_all(home.join(".claude/skills/empty-folder")).expect("I can make it");
        // Codex bundled with skill (1 step below).
        write(
            &home.join(".codex/skills/.system/beta/SKILL.md"),
            "---\nname: beta\ndescription: Included\n---\n",
        );
        // front matter is missing.
        write(
            &home.join(".agents/skills/plain/SKILL.md"),
            "# Heading only\n",
        );
        // If name is not present, the folder name.
        write(
            &project.join(".claude/skills/gamma/SKILL.md"),
            "---\ndescription: Project skill\n---\n",
        );
        write(
            &project.join(".agents/skills/delta/SKILL.md"),
            "\u{feff}---\r\nname: delta\r\ndescription: CRLF\r\n---\r\n",
        );

        let result = scan(&skill_roots(&home, Some(&project)));
        let found: Vec<(&str, &str, SkillScope)> = result
            .skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.description.as_str(), skill.scope))
            .collect();
        assert_eq!(
            found,
            vec![
                ("alpha", "Wrapped Description", SkillScope::ClaudeUser),
                ("beta", "Included", SkillScope::CodexUser),
                ("gamma", "Project skill", SkillScope::ClaudeProject),
                ("delta", "CRLF", SkillScope::SharedProject),
            ]
        );
        assert_eq!(
            result.skills[0].path,
            home.join(".claude/skills/alpha/SKILL.md")
        );
        let mut skipped: Vec<PathBuf> = result
            .skipped
            .iter()
            .map(|skipped| skipped.path.clone())
            .collect();
        skipped.sort();
        assert_eq!(
            skipped,
            vec![
                home.join(".agents/skills/plain/SKILL.md"),
                home.join(".claude/skills/broken/SKILL.md"),
                home.join(".claude/skills/unclosed/SKILL.md"),
            ]
        );
        std::fs::remove_dir_all(&home).expect("cleanup will be");
    }

    #[test]
    fn front_matter_errors_are_specific() {
        assert_eq!(
            parse_front_matter("# no front matter"),
            Err(FrontMatterError::Missing)
        );
        assert_eq!(
            parse_front_matter("---\nname: a\n"),
            Err(FrontMatterError::Unclosed)
        );
        assert_eq!(
            parse_front_matter("---\n---\n"),
            Err(FrontMatterError::NoDescription)
        );
        assert_eq!(
            parse_front_matter("---\nname: a\ndescription: \"\"\n---\n"),
            Err(FrontMatterError::NoDescription)
        );
        assert!(matches!(
            parse_front_matter("---\nname: a\ndescription: [1, 2]\n---\n"),
            Err(FrontMatterError::Invalid(_))
        ));
    }

    #[test]
    fn roots_skip_the_project_when_it_is_the_home() {
        let home = Path::new("/home/test");
        let roots = skill_roots(home, Some(home));
        // `~/.agents/skills` is counted once as the shared location; `.claude/skills` is the same.
        assert_eq!(roots.len(), 3);
        let with_project = skill_roots(home, Some(Path::new("/work/repo")));
        assert_eq!(with_project.len(), 5);
        assert_eq!(with_project[3].scope, SkillScope::ClaudeProject);
        assert_eq!(with_project[3].path, Path::new("/work/repo/.claude/skills"));
        assert_eq!(with_project[4].path, Path::new("/work/repo/.agents/skills"));
    }

    #[test]
    fn default_agents_follow_existing_config_folders() {
        let home = scratch_home("detect");
        assert_eq!(default_agents(&home), vec![SkillAgent::ClaudeCode]);
        std::fs::create_dir_all(home.join(".codex")).expect("I can make it");
        assert_eq!(default_agents(&home), vec![SkillAgent::Codex]);
        std::fs::create_dir_all(home.join(".claude")).expect("I can make it");
        assert_eq!(default_agents(&home), SkillAgent::ALL.to_vec());
        std::fs::remove_dir_all(&home).expect("cleanup will be");
    }

    #[test]
    fn agent_values_and_paths() {
        assert_eq!(parse_agents("claude"), Some(vec![SkillAgent::ClaudeCode]));
        assert_eq!(parse_agents("codex"), Some(vec![SkillAgent::Codex]));
        assert_eq!(parse_agents("all"), Some(SkillAgent::ALL.to_vec()));
        assert_eq!(parse_agents("cursor"), None);
        let home = Path::new("/home/test");
        assert_eq!(
            stub_path(&SkillAgent::Codex.user_skills_dir(home)),
            Path::new("/home/test/.codex/skills/mycoder/SKILL.md")
        );
        assert_eq!(
            stub_path(&SkillAgent::ClaudeCode.project_skills_dir(Path::new("/work/repo"))),
            Path::new("/work/repo/.claude/skills/mycoder/SKILL.md")
        );
        assert_eq!(
            display_path(Path::new("/home/test/.claude/skills"), home),
            Path::new("~").join(".claude/skills").display().to_string()
        );
        assert_eq!(
            display_path(Path::new("/work/repo"), home),
            Path::new("/work/repo").display().to_string()
        );
    }
}
