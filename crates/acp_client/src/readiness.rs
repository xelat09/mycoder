//! readiness — check whether an agent works on this machine and what version it has, **read-only**
//! (for the Settings › AI Agents page, issue #38 H2 presentation).
//!
//! - **Facts** ([`HostFacts`]): executables on PATH and the versions of the npm packages containing them, npx's cache,
//!   versions installed in mycoder's location, placed binary versions, and login traces (whether credential files exist
//!   and the names of environment variables). The local machine is read directly ([`local_facts`]).
//!   Never launches the CLI as a subprocess (does not even ask `--version`) and never reads credential contents.
//! - **Assessment** ([`assess`]): decides from the facts whether an agent is "ready", what is missing (node, uv, the CLI
//!   itself, a command, login), or whether it cannot launch on this host, plus version information (current and registry
//!   versions, and whether to align on the next launch). It follows the same order as launch resolution
//!   ([`crate::AgentKind::resolve_command_on`], [`crate::custom`]) without changing launch behavior.

use crate::custom::{registry_launch, Agent, CustomAgent, CustomLaunch, LaunchError};
use crate::registry::{split_npm_spec, DistributionKind, Launch, Registry};
use crate::{AgentAuthState, AgentKind, AgentOverride};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Tools (things used to fetch or launch an agent).
const TOOLS: [&str; 4] = ["node", "npx", "uv", "uvx"];

/// How many levels to search upward from an executable for package.json (`bin/x` → `lib/node_modules/<scope>/<name>/dist/x.js`).
const PACKAGE_SEARCH_DEPTH: usize = 8;

/// Facts read on a host (read-only; never holds credential contents).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFacts {
    /// Executables found (name → path).
    pub commands: BTreeMap<String, String>,
    /// npm packages containing the executables (executable name → (package name, version)).
    pub command_packages: BTreeMap<String, (String, String)>,
    /// Versions of installed npm packages (package name → version, from npx's cache and mycoder's location).
    pub npm_versions: BTreeMap<String, BTreeSet<String>>,
    /// Placed registry binaries (id → version → whether sha256 was verified; local machine only).
    pub binary_versions: BTreeMap<String, BTreeMap<String, bool>>,
    /// Files present relative to the home directory (login traces, relative paths).
    pub home_files: BTreeSet<String>,
    /// Names of environment variables with values (login traces; values are not retained).
    pub env: BTreeSet<String>,
}

impl HostFacts {
    pub fn has_command(&self, name: &str) -> bool {
        self.commands.contains_key(name)
    }

    /// Whether node-based agents can be launched (node or npx exists).
    fn node(&self) -> bool {
        self.has_command("node") || self.has_command("npx")
    }

    /// The version if `command` belongs to the npm package `package`.
    fn command_version(&self, command: &str, package: &str) -> Option<String> {
        self.command_packages
            .get(command)
            .filter(|(name, _)| name == package)
            .map(|(_, version)| version.clone())
    }
}

/// Missing prerequisites (order is the display order).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Missing {
    /// node (used to fetch and launch via npx, or install with `npm i -g`).
    Node,
    /// uv (used to launch via uvx, or install with `uv tool install`).
    Uv,
    /// The agent's CLI executable (the name on PATH).
    Cli(String),
    /// A custom command (launch override or added agent) was not found.
    Command(String),
    /// Not logged in (the CLI exists).
    Login,
}

/// Whether an agent works on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// Ready (all prerequisites present and login verified; for added agents that cannot be checked, only prerequisites are checked).
    Ready,
    /// Prerequisites are present but login is only inferred from traces (could not be verified; not checked over SSH).
    Unverified,
    /// Something is missing.
    Missing(Vec<Missing>),
    /// Cannot launch on this host (not in the registry, no distribution, binary on an SSH host, etc.).
    Unavailable(LaunchError),
}

/// What to show in the version row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionInfo {
    /// No version to show.
    None,
    /// Launches with a custom command (mycoder does not decide the version). `command` includes arguments.
    OwnCommand { command: String },
    /// Uses the PATH executable as is (version is up to it; mycoder does not align it). `registry` is informational.
    Path {
        command: String,
        current: Option<String>,
        registry: Option<String>,
    },
    /// Not present on this host, but a version exists in the registry (informational).
    Registry { version: String },
    /// mycoder launches the registry version (npx / uvx / binary).
    Managed {
        kind: DistributionKind,
        /// The version installed or placed on this host (`None` if absent or unreadable).
        current: Option<String>,
        /// The version to launch (the registry version).
        target: String,
        /// Whether `target` can be fetched on the next launch (the tool is available).
        fetchable: bool,
        /// Whether a verification value for the binary exists (an installed version is accepted as marked; meaningful only for binaries).
        verified: bool,
    },
}

/// Assessment for one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentReadiness {
    pub readiness: Readiness,
    pub version: VersionInfo,
    /// Distribution form of an agent added from the registry (the form usable on this host, or the first available form).
    pub distribution: Option<DistributionKind>,
}

/// Decide what to read from the list of agents.
#[derive(Debug, Default, PartialEq, Eq)]
struct Wanted {
    commands: BTreeSet<String>,
    /// Names for which Zed's npx cache is also checked if absent from PATH (built-in adapters, local machine only).
    adapters: BTreeSet<String>,
    packages: BTreeSet<String>,
    files: BTreeSet<&'static str>,
    env: BTreeSet<&'static str>,
    /// (id, platform key); binaries for this machine only.
    binaries: BTreeSet<(String, String)>,
}

/// npm distribution launched by a built-in from the registry (package name, version). `None` if the registry entry is not npx
/// (as in launch resolution, built-ins use only the registry's npm version).
pub(crate) fn builtin_registry_npm(
    kind: &AgentKind,
    registry: Option<&Registry>,
) -> Option<(String, String)> {
    let entry = registry?.agent(kind.registry_id?)?;
    let npx = entry.npm()?;
    let (name, version) = split_npm_spec(&npx.package);
    Some((
        name.to_string(),
        version.unwrap_or(&entry.version).to_string(),
    ))
}

fn wanted(
    agents: &[Agent],
    overrides: &BTreeMap<String, AgentOverride>,
    registry: Option<&Registry>,
) -> Wanted {
    let mut wanted = Wanted::default();
    wanted
        .commands
        .extend(TOOLS.iter().map(|tool| tool.to_string()));
    for agent in agents {
        match agent {
            Agent::Builtin(kind) => {
                wanted.commands.insert(kind.bin.to_string());
                wanted.commands.insert(kind.cli_bin.to_string());
                wanted.adapters.insert(kind.bin.to_string());
                if let Some(command) = overrides.get(kind.id).and_then(|own| own.command.as_ref()) {
                    wanted.commands.insert(command.clone());
                }
                if let Some((name, _)) = builtin_registry_npm(kind, registry) {
                    wanted.packages.insert(name);
                }
                if let Some(package) = kind.package {
                    wanted
                        .packages
                        .insert(split_npm_spec(package).0.to_string());
                }
                let traces = kind.login_traces();
                wanted
                    .env
                    .extend(traces.ready_env.iter().chain(traces.env).copied());
                wanted.files.extend(traces.files.iter().copied());
            }
            Agent::Custom(custom) => match &custom.launch {
                CustomLaunch::Command { command, .. } => {
                    wanted.commands.insert(command.clone());
                }
                CustomLaunch::Registry { .. } => {
                    match registry_launch(&custom.id, registry, crate::registry::platform_key()) {
                        Ok((_, Launch::Npx(npx))) => {
                            wanted
                                .packages
                                .insert(split_npm_spec(&npx.package).0.to_string());
                        }
                        Ok((_, Launch::Binary { platform, .. })) => {
                            wanted.binaries.insert((custom.id.clone(), platform));
                        }
                        Ok((_, Launch::Uvx(_))) | Err(_) => {}
                    }
                }
            },
        }
    }
    wanted
}

// ── This machine ───────────────────────────────────────────────────────────────

/// Read facts about this machine (**blocking; only files and PATH**. Call from a background task).
pub fn local_facts(
    agents: &[Agent],
    overrides: &BTreeMap<String, AgentOverride>,
    registry: Option<&Registry>,
) -> HostFacts {
    let wanted = wanted(agents, overrides, registry);
    let mut facts = HostFacts::default();
    for name in &wanted.commands {
        let found = crate::find_in_path(name).or_else(|| {
            wanted
                .adapters
                .contains(name)
                .then(|| crate::zed_cached_agent(name))
                .flatten()
        });
        if let Some(path) = found {
            if let Some(package) = npm_package_of(&path) {
                facts.command_packages.insert(name.clone(), package);
            }
            facts
                .commands
                .insert(name.clone(), path.to_string_lossy().into_owned());
        }
    }
    let npx_cache = crate::npm_npx_cache_root();
    for package in &wanted.packages {
        let mut versions: BTreeSet<String> = crate::install::installed_versions(package)
            .into_iter()
            .collect();
        if let Some(cache) = &npx_cache {
            versions.extend(npx_cache_versions(cache, package));
        }
        if !versions.is_empty() {
            facts.npm_versions.insert(package.clone(), versions);
        }
    }
    if let Some(root) = crate::deploy::binary_root() {
        for (id, platform) in &wanted.binaries {
            let deployed: BTreeMap<String, bool> =
                crate::deploy::deployed_versions(&root, id, platform)
                    .into_iter()
                    .map(|deployed| (deployed.version, deployed.verified))
                    .collect();
            if !deployed.is_empty() {
                facts.binary_versions.insert(id.clone(), deployed);
            }
        }
    }
    for file in &wanted.files {
        let present = if *file == crate::OPENCODE_AUTH {
            crate::opencode_auth_exists()
        } else {
            crate::home_path_exists(file)
        };
        if present {
            facts.home_files.insert(file.to_string());
        }
    }
    for name in &wanted.env {
        if crate::env_has_any(&[*name]) {
            facts.env.insert(name.to_string());
        }
    }
    facts
}

/// The npm package containing an executable (name, version). Follows symlinks and searches upward for package.json.
fn npm_package_of(path: &Path) -> Option<(String, String)> {
    let real = paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut directory = real.parent();
    for _ in 0..PACKAGE_SEARCH_DEPTH {
        let current = directory?;
        if let Some(found) = read_package(&current.join("package.json")) {
            return Some(found);
        }
        directory = current.parent();
    }
    None
}

/// The name and version from package.json (only when both are present).
fn read_package(manifest: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some((
        json.get("name")?.as_str()?.to_string(),
        json.get("version")?.as_str()?.to_string(),
    ))
}

/// The version in npx's cache (`<cache>/<hash>/node_modules/<package>`).
fn npx_cache_versions(cache: &Path, package: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let (name, version) = read_package(
                &entry
                    .path()
                    .join("node_modules")
                    .join(package)
                    .join("package.json"),
            )?;
            (name == package).then_some(version)
        })
        .collect()
}

// ── Assessment ─────────────────────────────────────────────────────────────────

/// Assessment for one agent. `login` is the result of the local built-in login check (`None` = decide from
/// traces alone). `own` is the built-in launch override (`agent_servers.<id>` in settings.json).
pub fn assess(
    agent: &Agent,
    facts: &HostFacts,
    login: Option<AgentAuthState>,
    own: Option<&AgentOverride>,
    registry: Option<&Registry>,
) -> AgentReadiness {
    match agent {
        Agent::Builtin(kind) => assess_builtin(kind, facts, login, own, registry),
        Agent::Custom(custom) => assess_custom(custom, facts, registry),
    }
}

/// The tool used to install a built-in CLI (`Node` = install with npm, `Uv` = install with uv, otherwise `None`).
/// Used by the settings "Preparation steps" panel to list steps with ✓ on completed ones (missing items are decided by [`assess`]).
pub fn install_prerequisite(kind: &AgentKind) -> Option<Missing> {
    install_tool(kind)
}

/// The tool used to install a built-in CLI (derived from the first word of `install_cmd`).
fn install_tool(kind: &AgentKind) -> Option<Missing> {
    let command = kind.install_cmd.trim_start();
    if command.starts_with("npm ") {
        Some(Missing::Node)
    } else if command.starts_with("uv ") {
        Some(Missing::Uv)
    } else {
        None
    }
}

fn command_line(command: &str, args: &[String]) -> String {
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

fn assess_builtin(
    kind: &AgentKind,
    facts: &HostFacts,
    login: Option<AgentAuthState>,
    own: Option<&AgentOverride>,
    registry: Option<&Registry>,
) -> AgentReadiness {
    let own_command = own.and_then(|own| own.command.as_deref());
    let registry_npm = builtin_registry_npm(kind, registry);
    let npm_based = registry_npm.is_some() || kind.package.is_some();
    let mut missing: BTreeSet<Missing> = BTreeSet::new();
    match own_command {
        Some(command) => {
            if !facts.has_command(command) {
                missing.insert(Missing::Command(command.to_string()));
            }
        }
        None => {
            // Adapter: whether it is on PATH (also Zed's cache on this machine) or its npm distribution can be fetched with node.
            let adapter = facts.has_command(kind.bin) || (npm_based && facts.node());
            if !adapter {
                missing.insert(if npm_based {
                    Missing::Node
                } else {
                    Missing::Cli(kind.bin.to_string())
                });
            }
        }
    }
    let cli_present = facts.has_command(kind.cli_bin);
    if !cli_present {
        match install_tool(kind) {
            Some(Missing::Node) if !facts.node() => {
                missing.insert(Missing::Node);
            }
            Some(Missing::Uv) if !facts.has_command("uv") => {
                missing.insert(Missing::Uv);
            }
            _ => {}
        }
        missing.insert(Missing::Cli(kind.cli_bin.to_string()));
    }
    let mut unverified = false;
    if cli_present {
        let state = login.unwrap_or_else(|| {
            kind.auth_state_from_traces(
                |name| facts.env.contains(name),
                |file| facts.home_files.contains(file),
            )
        });
        match state {
            AgentAuthState::Available => {}
            AgentAuthState::Configured => unverified = true,
            AgentAuthState::SignedOut => {
                missing.insert(Missing::Login);
            }
        }
    }
    let readiness = if !missing.is_empty() {
        Readiness::Missing(missing.into_iter().collect())
    } else if unverified {
        Readiness::Unverified
    } else {
        Readiness::Ready
    };
    AgentReadiness {
        readiness,
        version: builtin_version(kind, facts, own, registry, registry_npm),
        distribution: None,
    }
}

fn builtin_version(
    kind: &AgentKind,
    facts: &HostFacts,
    own: Option<&AgentOverride>,
    registry: Option<&Registry>,
    registry_npm: Option<(String, String)>,
) -> VersionInfo {
    if let Some(own) = own {
        if let Some(command) = &own.command {
            return VersionInfo::OwnCommand {
                command: command_line(command, &own.args),
            };
        }
    }
    let path_current = |name: &str| facts.command_version(kind.bin, name);
    match registry_npm {
        Some((name, target)) => {
            let present = facts.npm_versions.get(&name);
            let target_present = present.is_some_and(|versions| versions.contains(&target));
            // The PATH adapter is used when this machine has neither npx nor the same version (same order as launch resolution).
            let uses_path =
                facts.has_command(kind.bin) && (!facts.has_command("npx") && !target_present);
            if uses_path {
                return VersionInfo::Path {
                    command: kind.bin.to_string(),
                    current: path_current(&name),
                    registry: Some(target),
                };
            }
            VersionInfo::Managed {
                kind: DistributionKind::Npx,
                current: pick(present.into_iter().flatten(), &target),
                target,
                fetchable: facts.has_command("npx"),
                verified: false,
            }
        }
        None => {
            let registry_version = kind
                .registry_id
                .and_then(|id| registry?.agent(id))
                .map(|entry| entry.version.clone());
            if facts.has_command(kind.bin) {
                VersionInfo::Path {
                    command: kind.bin.to_string(),
                    current: kind
                        .package
                        .and_then(|package| path_current(split_npm_spec(package).0)),
                    registry: registry_version,
                }
            } else if let Some(version) = registry_version {
                VersionInfo::Registry { version }
            } else {
                VersionInfo::None
            }
        }
    }
}

fn assess_custom(
    custom: &CustomAgent,
    facts: &HostFacts,
    registry: Option<&Registry>,
) -> AgentReadiness {
    let (command, args) = match &custom.launch {
        CustomLaunch::Command { command, args, .. } => (command, args),
        CustomLaunch::Registry { .. } => return assess_registry(custom, facts, registry),
    };
    AgentReadiness {
        readiness: if facts.has_command(command) {
            Readiness::Ready
        } else {
            Readiness::Missing(vec![Missing::Command(command.clone())])
        },
        version: VersionInfo::OwnCommand {
            command: command_line(command, args),
        },
        distribution: None,
    }
}

fn assess_registry(
    custom: &CustomAgent,
    facts: &HostFacts,
    registry: Option<&Registry>,
) -> AgentReadiness {
    let entry = registry.and_then(|registry| registry.agent(&custom.id));
    let first_kind = entry.and_then(|entry| entry.kinds().first().copied());
    let (entry, launch) =
        match registry_launch(&custom.id, registry, crate::registry::platform_key()) {
            Ok(found) => found,
            Err(error) => {
                return AgentReadiness {
                    readiness: Readiness::Unavailable(error),
                    version: VersionInfo::None,
                    distribution: first_kind,
                };
            }
        };
    let distribution = Some(launch.kind());
    let (readiness, version) = match launch {
        Launch::Npx(npx) => {
            let (name, version) = split_npm_spec(&npx.package);
            let target = version.unwrap_or(&entry.version).to_string();
            (
                if facts.node() {
                    Readiness::Ready
                } else {
                    Readiness::Missing(vec![Missing::Node])
                },
                VersionInfo::Managed {
                    kind: DistributionKind::Npx,
                    current: pick(facts.npm_versions.get(name).into_iter().flatten(), &target),
                    target,
                    fetchable: facts.has_command("npx"),
                    verified: false,
                },
            )
        }
        Launch::Uvx(_) => {
            let uv = facts.has_command("uvx");
            (
                if uv {
                    Readiness::Ready
                } else {
                    Readiness::Missing(vec![Missing::Uv])
                },
                // The uv cache is not read (the current version is unknown). uvx launches with an explicit version.
                VersionInfo::Managed {
                    kind: DistributionKind::Uvx,
                    current: None,
                    target: entry.version.clone(),
                    fetchable: uv,
                    verified: false,
                },
            )
        }
        Launch::Binary { distribution, .. } => {
            let deployed = facts.binary_versions.get(&custom.id);
            let current = pick(
                deployed.into_iter().flat_map(BTreeMap::keys),
                &entry.version,
            );
            let verified = match (&current, deployed) {
                (Some(current), Some(deployed)) if *current == entry.version => {
                    deployed.get(current).copied().unwrap_or(false)
                }
                _ => distribution.sha256.is_some(),
            };
            (
                Readiness::Ready,
                VersionInfo::Managed {
                    kind: DistributionKind::Binary,
                    current,
                    target: entry.version.clone(),
                    fetchable: true,
                    verified,
                },
            )
        }
    };
    AgentReadiness {
        readiness,
        version,
        distribution,
    }
}

/// Among installed versions, prefer `target` if present, otherwise the newest.
fn pick<'a>(versions: impl IntoIterator<Item = &'a String>, target: &str) -> Option<String> {
    let versions: Vec<&String> = versions.into_iter().collect();
    if versions.iter().any(|version| version.as_str() == target) {
        return Some(target.to_string());
    }
    versions
        .into_iter()
        .max_by(|left, right| compare_versions(left, right))
        .cloned()
}

/// Compare versions as sequences of numbers (`1.10.0` > `1.9.3`); fall back to string comparison if numbers do not decide.
pub fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    fn numbers(version: &str) -> Vec<u64> {
        version
            .split(['.', '-', '+'])
            .map_while(|part| {
                let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().ok()
            })
            .collect()
    }
    numbers(left)
        .cmp(&numbers(right))
        .then_with(|| left.cmp(right))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::CustomAgent;
    use crate::AGENTS;
    use std::sync::Arc;

    fn builtin(id: &str) -> Agent {
        Agent::Builtin(
            AGENTS
                .iter()
                .find(|agent| agent.id == id)
                .expect("built-in is present"),
        )
    }

    fn custom(id: &str, launch: CustomLaunch) -> Agent {
        Agent::Custom(Arc::new(CustomAgent {
            id: id.to_string(),
            label: id.to_string(),
            launch,
        }))
    }

    fn from_registry(id: &str) -> Agent {
        custom(
            id,
            CustomLaunch::Registry {
                env: BTreeMap::new(),
            },
        )
    }

    /// A registry shaped like the real one (three forms: built-in npx, PATH CLI binary, and added agents).
    fn registry() -> Registry {
        let platform = crate::registry::platform_key().unwrap_or("darwin-aarch64");
        crate::registry::parse(&format!(
            r#"{{"version":"1.0.0","agents":[
              {{"id":"claude-acp","name":"Claude Agent","version":"0.84.0","description":"",
                "distribution":{{"npx":{{"package":"@agentclientprotocol/claude-agent-acp@0.84.0"}}}}}},
              {{"id":"codex-acp","name":"Codex","version":"2.1.0","description":"",
                "distribution":{{"npx":{{"package":"@agentclientprotocol/codex-acp@2.1.0"}}}}}},
              {{"id":"github-copilot-cli","name":"Copilot","version":"1.0.90","description":"",
                "distribution":{{"npx":{{"package":"@github/copilot@1.0.90"}}}}}},
              {{"id":"opencode","name":"OpenCode","version":"1.18.34","description":"",
                "distribution":{{"binary":{{"{platform}":{{"archive":"https://example.invalid/o.tar.gz","cmd":"./opencode"}}}}}}}},
              {{"id":"kimi","name":"Kimi","version":"1.52.0","description":"",
                "distribution":{{"binary":{{"{platform}":{{"archive":"https://example.invalid/k.tar.gz","cmd":"./kimi"}}}}}}}},
              {{"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"",
                "distribution":{{"npx":{{"package":"pi-acp@0.0.34"}}}}}},
              {{"id":"fast-agent","name":"fast-agent","version":"0.10.1","description":"",
                "distribution":{{"uvx":{{"package":"fast-agent-acp==0.10.1"}}}}}},
              {{"id":"amp-acp","name":"Amp","version":"0.9.0","description":"",
                "distribution":{{"binary":{{"{platform}":{{"archive":"https://example.invalid/a.tar.gz",
                                                           "cmd":"./amp-acp","sha256":"{sha}"}}}}}}}}
            ]}}"#,
            sha = "0".repeat(64)
        ))
        .expect("can read the fixture")
    }

    fn facts(commands: &[&str]) -> HostFacts {
        HostFacts {
            commands: commands
                .iter()
                .map(|name| (name.to_string(), format!("/bin/{name}")))
                .collect(),
            ..HostFacts::default()
        }
    }

    fn npm(facts: &mut HostFacts, package: &str, versions: &[&str]) {
        facts.npm_versions.insert(
            package.to_string(),
            versions.iter().map(|version| version.to_string()).collect(),
        );
    }

    /// Built-ins on this machine: those with all prerequisites and verified login are "ready". The current version is the cached version
    /// (the registry version if available, otherwise the newest), compared alongside the registry version.
    #[test]
    fn a_builtin_is_ready_with_its_cached_adapter_version() {
        let registry = registry();
        let mut local = facts(&["node", "npx", "claude", "codex"]);
        npm(
            &mut local,
            "@agentclientprotocol/claude-agent-acp",
            &["0.81.2", "0.84.0"],
        );
        npm(
            &mut local,
            "@agentclientprotocol/codex-acp",
            &["1.11.0", "1.13.1", "1.9.9"],
        );
        let claude = assess(
            &builtin("claude"),
            &local,
            Some(AgentAuthState::Available),
            None,
            Some(&registry),
        );
        assert_eq!(claude.readiness, Readiness::Ready);
        assert_eq!(
            claude.version,
            VersionInfo::Managed {
                kind: DistributionKind::Npx,
                current: Some("0.84.0".to_string()),
                target: "0.84.0".to_string(),
                fetchable: true,
                verified: false,
            }
        );
        let codex = assess(
            &builtin("codex"),
            &local,
            Some(AgentAuthState::Configured),
            None,
            Some(&registry),
        );
        assert_eq!(codex.readiness, Readiness::Unverified);
        assert_eq!(
            codex.version,
            VersionInfo::Managed {
                kind: DistributionKind::Npx,
                current: Some("1.13.1".to_string()),
                target: "2.1.0".to_string(),
                fetchable: true,
                verified: false,
            },
            "newest by numeric comparison (1.13.1 > 1.9.9)"
        );
    }

    /// Missing items: the CLI itself, the tool to install it (npm → node / uv tool → uv), and login (only when the CLI exists).
    #[test]
    fn missing_tools_cli_and_login_are_listed_in_order() {
        let registry = registry();
        let bare = facts(&[]);
        assert_eq!(
            assess(&builtin("copilot"), &bare, None, None, Some(&registry)).readiness,
            Readiness::Missing(vec![Missing::Node, Missing::Cli("copilot".to_string())])
        );
        let with_node = facts(&["node", "npx"]);
        assert_eq!(
            assess(&builtin("copilot"), &with_node, None, None, Some(&registry)).readiness,
            Readiness::Missing(vec![Missing::Cli("copilot".to_string())]),
            "adapter available via npx; only the CLI is missing"
        );
        assert_eq!(
            assess(&builtin("kimi"), &with_node, None, None, Some(&registry)).readiness,
            Readiness::Missing(vec![Missing::Uv, Missing::Cli("kimi".to_string())]),
            "kimi installs with uv; with no npm distribution it cannot launch without the CLI"
        );
        let signed_out = facts(&["node", "npx", "claude"]);
        assert_eq!(
            assess(
                &builtin("claude"),
                &signed_out,
                Some(AgentAuthState::SignedOut),
                None,
                Some(&registry)
            )
            .readiness,
            Readiness::Missing(vec![Missing::Login])
        );
    }

    /// A built-in whose launch is overridden by a custom command reports no version; only the command's presence is checked.
    #[test]
    fn an_overridden_builtin_is_judged_by_its_own_command() {
        let own = AgentOverride {
            command: Some("my-codex-acp".to_string()),
            args: vec!["--verbose".to_string()],
            env: BTreeMap::new(),
        };
        let found = facts(&["codex", "my-codex-acp"]);
        let codex = assess(
            &builtin("codex"),
            &found,
            Some(AgentAuthState::Available),
            Some(&own),
            Some(&registry()),
        );
        assert_eq!(codex.readiness, Readiness::Ready);
        assert_eq!(
            codex.version,
            VersionInfo::OwnCommand {
                command: "my-codex-acp --verbose".to_string()
            }
        );
        let missing = facts(&["codex"]);
        assert_eq!(
            assess(
                &builtin("codex"),
                &missing,
                Some(AgentAuthState::Available),
                Some(&own),
                None
            )
            .readiness,
            Readiness::Missing(vec![Missing::Command("my-codex-acp".to_string())])
        );
    }

    /// A built-in whose registry entry is not npx (opencode) uses the PATH CLI as is (mycoder does not align it).
    /// Login is inferred from traces only (not verified).
    #[test]
    fn path_clis_are_not_moved_to_the_registry_version() {
        let registry = registry();
        let mut local = facts(&["opencode"]);
        local.command_packages.insert(
            "opencode".to_string(),
            ("opencode-ai".to_string(), "1.17.0".to_string()),
        );
        let opencode = assess(
            &builtin("opencode"),
            &local,
            Some(AgentAuthState::Available),
            None,
            Some(&registry),
        );
        assert_eq!(opencode.readiness, Readiness::Ready);
        assert_eq!(
            opencode.version,
            VersionInfo::Path {
                command: "opencode".to_string(),
                current: Some("1.17.0".to_string()),
                registry: Some("1.18.34".to_string()),
            }
        );
    }

    /// Added agents: custom command, npx (node), uvx (uv), binary (downloaded on first launch), and
    /// agents not in the registry.
    #[test]
    fn added_agents_are_judged_by_their_distribution() {
        let registry = registry();
        let dsh = custom(
            "dsh",
            CustomLaunch::Command {
                command: "dsh-acp".to_string(),
                args: vec!["--acp".to_string()],
                env: BTreeMap::new(),
            },
        );
        let bare = facts(&[]);
        let judged = assess(&dsh, &bare, None, None, Some(&registry));
        assert_eq!(
            judged.readiness,
            Readiness::Missing(vec![Missing::Command("dsh-acp".to_string())])
        );
        assert_eq!(
            judged.version,
            VersionInfo::OwnCommand {
                command: "dsh-acp --acp".to_string()
            }
        );

        let pi = assess(&from_registry("pi-acp"), &bare, None, None, Some(&registry));
        assert_eq!(pi.readiness, Readiness::Missing(vec![Missing::Node]));
        assert_eq!(pi.distribution, Some(DistributionKind::Npx));
        let mut with_node = facts(&["node", "npx"]);
        npm(&mut with_node, "pi-acp", &["0.0.30"]);
        let pi = assess(
            &from_registry("pi-acp"),
            &with_node,
            None,
            None,
            Some(&registry),
        );
        assert_eq!(pi.readiness, Readiness::Ready);
        assert_eq!(
            pi.version,
            VersionInfo::Managed {
                kind: DistributionKind::Npx,
                current: Some("0.0.30".to_string()),
                target: "0.0.34".to_string(),
                fetchable: true,
                verified: false,
            }
        );

        assert_eq!(
            assess(
                &from_registry("fast-agent"),
                &with_node,
                None,
                None,
                Some(&registry)
            )
            .readiness,
            Readiness::Missing(vec![Missing::Uv])
        );

        if crate::registry::platform_key().is_some() {
            let mut deployed = facts(&[]);
            deployed.binary_versions.insert(
                "amp-acp".to_string(),
                [("0.8.0".to_string(), false)].into_iter().collect(),
            );
            let amp = assess(
                &from_registry("amp-acp"),
                &deployed,
                None,
                None,
                Some(&registry),
            );
            assert_eq!(amp.readiness, Readiness::Ready);
            assert_eq!(
                amp.version,
                VersionInfo::Managed {
                    kind: DistributionKind::Binary,
                    current: Some("0.8.0".to_string()),
                    target: "0.9.0".to_string(),
                    fetchable: true,
                    verified: true,
                },
                "the version downloaded next is verified against the registry sha256"
            );
        }
    }

    #[test]
    fn versions_compare_by_number() {
        use std::cmp::Ordering;
        assert_eq!(compare_versions("1.10.0", "1.9.3"), Ordering::Greater);
        assert_eq!(compare_versions("0.84.0", "0.84.0"), Ordering::Equal);
        assert_eq!(compare_versions("2.1.0", "10.0.0"), Ordering::Less);
        let versions = ["0.9.0".to_string(), "0.10.0".to_string()];
        assert_eq!(pick(&versions, "0.11.0"), Some("0.10.0".to_string()));
        assert_eq!(pick(&versions, "0.9.0"), Some("0.9.0".to_string()));
        assert_eq!(pick(&[], "0.9.0"), None);
    }

    #[test]
    fn what_to_read_follows_the_agents() {
        let registry = registry();
        let overrides: BTreeMap<String, AgentOverride> = [(
            "codex".to_string(),
            AgentOverride {
                command: Some("my-codex-acp".to_string()),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
        )]
        .into_iter()
        .collect();
        let agents = vec![
            builtin("claude"),
            builtin("codex"),
            from_registry("pi-acp"),
            from_registry("amp-acp"),
            custom(
                "dsh",
                CustomLaunch::Command {
                    command: "dsh-acp".to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
            ),
        ];
        let local = wanted(&agents, &overrides, Some(&registry));
        for name in [
            "node",
            "uvx",
            "claude",
            "claude-agent-acp",
            "codex",
            "my-codex-acp",
            "dsh-acp",
        ] {
            assert!(local.commands.contains(name), "{name}");
        }
        assert!(local
            .packages
            .contains("@agentclientprotocol/claude-agent-acp"));
        assert!(local.packages.contains("pi-acp"));
        assert!(local.files.contains(".claude/.credentials.json"));
        assert!(local.env.contains("ANTHROPIC_API_KEY"));
        if let Some(platform) = crate::registry::platform_key() {
            assert!(local
                .binaries
                .contains(&("amp-acp".to_string(), platform.to_string())));
        }
    }
}
