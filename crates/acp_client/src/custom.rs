//! custom — agents added via settings (H1, H2) and the combined "selectable agents" list including built-ins.
//!
//! There are two ways to add one: your own command (H1, `type: "custom"`) and an entry from the public ACP registry (H2,
//! `type: "registry"`, with id equal to the registry id, written by Settings' "Add Agent"). Registry entries
//! pick a distribution for this machine in the order binary → npx → uvx (binaries are downloaded by [`crate::deploy`]).
//!
//! Built-in [`AgentKind`]s ([`AGENTS`]) are `const`s verified by mycoder. These come from settings.json's
//! `agent_servers.<new id>` at runtime. acp_client doesn't know the settings schema
//! (dependency direction), so the settings layer maps them to [`CustomAgentSpec`] and passes them to [`AgentCatalog::new`].
//! The settings layer keeps the list as a copy per window (App) — no process-global mutable store
//! (so parallel tests don't overwrite each other's lists).
//!
//! Threads remember their agent by **display name** (DB `threads.agent`). So display names are offset from built-in names and
//! other added agents (`name (id)`). Lookup tries display name → id in order
//! (so threads created earlier don't lose their agent even if `name` was added or removed later).
//!
//! Writing one of the existing 7 ids (`codex`, etc.) into `agent_servers` is still **an override of that launch`,
//! not a new agent (`name` is ignored).

use crate::deploy::{BinaryTarget, DeployError, Deployed};
use crate::registry::{Launch, Registry, RegistryAgent};
use crate::{
    bounded_npm_spec, find_in_path, AgentCommand, AgentKind, AgentOverride, AGENTS,
};
use anyhow::Result;
use host::Host;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Background color for added agents' monograms (they have no brand color, so use one uniform color).
pub const CUSTOM_BRAND_COLOR: u32 = 0x4b_55_63;

/// Launch spec for an added agent (settings' `agent_servers.<id>` translated into acp_client terms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomLaunch {
    /// Own command (`type: "custom"`). mycoder launches it verbatim (no version resolution).
    Command {
        /// Absolute path or a name on PATH.
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    /// Public registry entry (`type: "registry"`, id equal to the registry id). Launch method comes from the registry's
    /// distribution, with the settings' `env` appended last (H2).
    Registry { env: BTreeMap<String, String> },
}

/// Why an added agent can't be launched (the UI words it; acp_client has no i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// This id isn't in the registry (not fetched yet, or removed from the registry).
    NotInRegistry { id: String },
    /// No distribution for this machine (OS/arch). `platform` is the local key (`None` if unknown).
    NoDistribution { platform: Option<String> },
    /// npx is missing (available after installing node).
    NeedsNode,
    /// uvx is missing (available after installing uv; mycoder won't install it automatically).
    NeedsUv,
    /// The binary hasn't been downloaded yet (it will be on first launch — [`Agent::deploy_command`]).
    NotDeployed,
    /// Couldn't place the binary (download failed, verification failed, or couldn't extract it).
    Deploy(DeployError),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::NotInRegistry { id } => {
                write!(formatter, "{id} is not in the ACP registry")
            }
            LaunchError::NoDistribution { platform } => write!(
                formatter,
                "no distribution for this machine ({})",
                platform.as_deref().unwrap_or("?")
            ),
            LaunchError::NeedsNode => write!(formatter, "npx is missing (node is required)"),
            LaunchError::NeedsUv => write!(formatter, "uvx is missing (uv is required)"),
            LaunchError::NotDeployed => write!(formatter, "the binary hasn't been downloaded yet"),
            LaunchError::Deploy(error) => write!(formatter, "couldn't place the binary: {error}"),
        }
    }
}

impl std::error::Error for LaunchError {}

/// Launch feasibility on this machine (used for the settings UI state and pre-launch checks; only inspects PATH, no child
/// process is started).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    /// Own command. `found` = found on PATH (or an absolute path).
    Command { found: bool },
    /// npx fetches and launches the registry version on first use.
    Npx { version: String },
    /// uvx (uv) fetches and launches the registry version on first use.
    Uvx { version: String },
    /// Launch a deployed registry binary. `deployed` = this version is present (otherwise it will be downloaded on first launch).
    /// `verified` = sha256 was/can be checked (`false` = the registry has no verification value).
    Binary {
        version: String,
        deployed: bool,
        verified: bool,
    },
}

/// Result of placing a binary (reported by the UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployOutcome {
    /// Version used.
    pub version: String,
    /// Whether sha256 was checked (`false` = the registry has no verification value).
    pub verified: bool,
    /// Couldn't download the new version (this value), so launched the locally available `version` instead.
    pub fallback_from: Option<String>,
}

/// Built-in agents that have a registry `id` entry (shown as "built-in" in the Add Agent dialog,
/// to prevent adding the same agent twice from the registry).
pub fn builtin_for_registry_id(id: &str) -> Option<&'static AgentKind> {
    AGENTS.iter().find(|agent| agent.registry_id == Some(id))
}

/// Look up a registry entry and the distribution to use for `platform`.
pub(crate) fn registry_launch<'a>(
    id: &str,
    registry: Option<&'a Registry>,
    platform: Option<&str>,
) -> std::result::Result<(&'a RegistryAgent, Launch), LaunchError> {
    let entry = registry
        .and_then(|registry| registry.agent(id))
        .ok_or_else(|| LaunchError::NotInRegistry { id: id.to_string() })?;
    let launch = entry
        .launch_for(platform)
        .ok_or_else(|| LaunchError::NoDistribution {
            platform: platform.map(str::to_string),
        })?;
    Ok((entry, launch))
}

/// Command to launch a deployed binary (registry args and env, with the settings' env appended last).
fn binary_command(
    command: PathBuf,
    binary: &crate::registry::BinaryDistribution,
    settings_env: &BTreeMap<String, String>,
    cwd: PathBuf,
) -> AgentCommand {
    let mut resolved = AgentCommand::new(command, binary.args.clone(), cwd);
    resolved.env = binary.env.clone();
    resolved.env.extend(settings_env.clone());
    resolved
}

/// Command to launch the registry version via npx (as with built-ins, a bounded version range; `-y` to fetch without prompting).
fn npx_command(
    npx_path: PathBuf,
    npx: &crate::registry::NpxDistribution,
    settings_env: &BTreeMap<String, String>,
    cwd: PathBuf,
) -> AgentCommand {
    let mut args = vec!["-y".to_string(), bounded_npm_spec(&npx.package)];
    args.extend(npx.args.iter().cloned());
    let mut resolved = AgentCommand::new(npx_path, args, cwd);
    resolved.env = npx.env.clone();
    resolved.env.extend(settings_env.clone());
    resolved
}

/// Command to launch the registry version via uvx (`uvx <package> <args>`; uvx accepts both `pkg==1.2.3` and `pkg@1.2.3`).
/// mycoder doesn't install uv — if it's missing, guide the user via [`LaunchError::NeedsUv`].
fn uvx_command(
    uvx_path: PathBuf,
    uvx: &crate::registry::UvxDistribution,
    settings_env: &BTreeMap<String, String>,
    cwd: PathBuf,
) -> AgentCommand {
    let mut args = vec![uvx.package.clone()];
    args.extend(uvx.args.iter().cloned());
    let mut resolved = AgentCommand::new(uvx_path, args, cwd);
    resolved.env = uvx.env.clone();
    resolved.env.extend(settings_env.clone());
    resolved
}

/// Reason when a tool (npx / uvx) is missing.
fn missing_tool(tool: &str) -> anyhow::Error {
    match tool {
        "npx" => LaunchError::NeedsNode.into(),
        "uvx" => LaunchError::NeedsUv.into(),
        _ => anyhow::anyhow!("{tool} not found"),
    }
}

/// One entry received from the settings layer (mapped from `agent_servers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomAgentSpec {
    /// Key in `agent_servers`. `enabled_agents` / `agent_config_defaults` are looked up by the same id.
    pub id: String,
    /// Name shown in the list (id if missing or empty).
    pub name: Option<String>,
    pub launch: CustomLaunch,
}

/// An added agent listed in the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomAgent {
    pub id: String,
    /// Name shown in the list, pills, and a thread's `agent` (unique against built-ins and other added agents).
    pub label: String,
    pub launch: CustomLaunch,
}

impl CustomAgent {
    /// Launch feasibility on this machine ([`LaunchPlan`]), or the reason it can't be launched.
    /// Absolute-path commands are also found here (joining with each PATH directory leaves an absolute path unchanged).
    pub fn plan(
        &self,
        registry: Option<&Registry>,
    ) -> std::result::Result<LaunchPlan, LaunchError> {
        self.plan_for(registry, crate::registry::platform_key())
    }

    /// Body of [`Self::plan`] (allows passing a platform).
    fn plan_for(
        &self,
        registry: Option<&Registry>,
        platform: Option<&str>,
    ) -> std::result::Result<LaunchPlan, LaunchError> {
        self.plan_in(
            registry,
            platform,
            crate::deploy::binary_root().as_deref(),
            &find_in_path,
        )
    }

    /// Body of [`Self::plan`] (allows passing platform, binary location, and tool lookup).
    fn plan_in(
        &self,
        registry: Option<&Registry>,
        platform: Option<&str>,
        binary_root: Option<&Path>,
        find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    ) -> std::result::Result<LaunchPlan, LaunchError> {
        match &self.launch {
            CustomLaunch::Command { command, .. } => Ok(LaunchPlan::Command {
                found: find_tool(command).is_some(),
            }),
            CustomLaunch::Registry { .. } => {
                let (entry, launch) = registry_launch(&self.id, registry, platform)?;
                match launch {
                    Launch::Npx(_) if find_tool("npx").is_some() => Ok(LaunchPlan::Npx {
                        version: entry.version.clone(),
                    }),
                    Launch::Npx(_) => Err(LaunchError::NeedsNode),
                    Launch::Uvx(_) if find_tool("uvx").is_some() => Ok(LaunchPlan::Uvx {
                        version: entry.version.clone(),
                    }),
                    Launch::Uvx(_) => Err(LaunchError::NeedsUv),
                    Launch::Binary {
                        platform,
                        distribution,
                    } => {
                        let installed = binary_root.and_then(|root| {
                            BinaryTarget {
                                id: &self.id,
                                version: &entry.version,
                                platform: &platform,
                                distribution: &distribution,
                            }
                            .installed(root)
                        });
                        Ok(LaunchPlan::Binary {
                            version: entry.version.clone(),
                            deployed: installed.is_some(),
                            verified: installed.map_or(distribution.sha256.is_some(), |deployed| {
                                deployed.verified
                            }),
                        })
                    }
                }
            }
        }
    }

    /// Whether a binary must be downloaded before launching locally (a registry binary whose version hasn't been
    /// placed yet). Only checks the filesystem.
    pub fn needs_deploy(&self, registry: Option<&Registry>) -> bool {
        matches!(
            self.plan(registry),
            Ok(LaunchPlan::Binary {
                deployed: false,
                ..
            })
        )
    }

    /// Download, verify, extract, and place the binary, then return the launch command (**blocking, network**. Call in the background).
    /// Only if the new version **couldn't be downloaded** fall back to the newest locally available other version (verification failure
    /// or extraction failure does not trigger a fallback = never silently run a broken or mismatched binary).
    fn deploy_command(
        &self,
        cwd: PathBuf,
        registry: Option<&Registry>,
    ) -> std::result::Result<(AgentCommand, DeployOutcome), LaunchError> {
        let root = crate::deploy::binary_root().ok_or(LaunchError::Deploy(DeployError::NoPlace))?;
        self.deploy_command_in(&root, cwd, registry, |target| target.deploy(&root))
    }

    /// Body of [`Self::deploy_command`] (allows passing location and deployment method; tests don't hit the network).
    fn deploy_command_in(
        &self,
        root: &Path,
        cwd: PathBuf,
        registry: Option<&Registry>,
        deploy: impl Fn(&BinaryTarget<'_>) -> std::result::Result<Deployed, DeployError>,
    ) -> std::result::Result<(AgentCommand, DeployOutcome), LaunchError> {
        let CustomLaunch::Registry { env } = &self.launch else {
            return Err(LaunchError::NotDeployed);
        };
        let (entry, launch) = registry_launch(&self.id, registry, crate::registry::platform_key())?;
        let Launch::Binary {
            platform,
            distribution,
        } = launch
        else {
            return Err(LaunchError::NotDeployed);
        };
        let target = BinaryTarget {
            id: &self.id,
            version: &entry.version,
            platform: &platform,
            distribution: &distribution,
        };
        let (deployed, fallback_from) = match deploy(&target) {
            Ok(deployed) => (deployed, None),
            Err(DeployError::Download { url, reason }) => {
                match crate::deploy::latest_other_installed(
                    root,
                    &self.id,
                    &platform,
                    &entry.version,
                ) {
                    Some(previous) => (previous, Some(entry.version.clone())),
                    None => return Err(LaunchError::Deploy(DeployError::Download { url, reason })),
                }
            }
            Err(error) => return Err(LaunchError::Deploy(error)),
        };
        let outcome = DeployOutcome {
            version: deployed.version.clone(),
            verified: deployed.verified,
            fallback_from,
        };
        Ok((
            binary_command(deployed.command, &distribution, env, cwd),
            outcome,
        ))
    }

    /// Build the launch command (no download). Own commands are looked up on PATH; if not found,
    /// pass them through verbatim (don't silently discard the user's choice — the failure shows the cause). Registry
    /// entries are built from their distribution.
    fn command_on(
        &self,
        host: &dyn Host,
        cwd: PathBuf,
        registry: Option<&Registry>,
    ) -> Result<AgentCommand> {
        let _ = host;
        self.command_with(cwd, registry, crate::registry::platform_key(), &|tool| {
            Ok(find_in_path(tool))
        })
    }

    /// Body of [`Self::command_on`]. `platform` = key for choosing a binary; `find_tool` = how to find a tool
    /// (npx / uvx / own command); locally that's PATH.
    fn command_with(
        &self,
        cwd: PathBuf,
        registry: Option<&Registry>,
        platform: Option<&str>,
        find_tool: &dyn Fn(&str) -> Result<Option<PathBuf>>,
    ) -> Result<AgentCommand> {
        match &self.launch {
            CustomLaunch::Command { command, args, env } => {
                let path = find_tool(command)?.unwrap_or_else(|| PathBuf::from(command));
                let mut resolved = AgentCommand::new(path, args.clone(), cwd);
                resolved.env = env.clone();
                Ok(resolved)
            }
            CustomLaunch::Registry { env } => {
                let (entry, launch) = match registry_launch(&self.id, registry, platform) {
                    Ok(found) => found,
                    Err(error) => return Err(error.into()),
                };
                match launch {
                    Launch::Npx(npx) => {
                        let npx_path = find_tool("npx")?.ok_or_else(|| missing_tool("npx"))?;
                        Ok(npx_command(npx_path, &npx, env, cwd))
                    }
                    Launch::Uvx(uvx) => {
                        let uvx_path = find_tool("uvx")?.ok_or_else(|| missing_tool("uvx"))?;
                        Ok(uvx_command(uvx_path, &uvx, env, cwd))
                    }
                    Launch::Binary {
                        platform,
                        distribution,
                    } => {
                        // Don't download here (this can be called from the UI thread). If not yet placed,
                        // the caller uses [`Agent::deploy_command`] in the background.
                        let installed = crate::deploy::binary_root().and_then(|root| {
                            BinaryTarget {
                                id: &self.id,
                                version: &entry.version,
                                platform: &platform,
                                distribution: &distribution,
                            }
                            .installed(&root)
                        });
                        let deployed = installed.ok_or(LaunchError::NotDeployed)?;
                        Ok(binary_command(deployed.command, &distribution, env, cwd))
                    }
                }
            }
        }
    }
}

/// One selectable agent: either built-in ([`AGENTS`]) or added via settings ([`CustomAgent`]).
#[derive(Clone)]
pub enum Agent {
    Builtin(&'static AgentKind),
    Custom(Arc<CustomAgent>),
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Agent::Builtin(kind) => formatter.debug_tuple("Builtin").field(&kind.id).finish(),
            Agent::Custom(custom) => formatter.debug_tuple("Custom").field(custom).finish(),
        }
    }
}

impl PartialEq for Agent {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Agent::Builtin(left), Agent::Builtin(right)) => left.id == right.id,
            (Agent::Custom(left), Agent::Custom(right)) => left == right,
            _ => false,
        }
    }
}

impl Eq for Agent {}

impl Agent {
    /// Settings key (id in `enabled_agents` / `agent_config_defaults` / `agent_servers`).
    pub fn id(&self) -> &str {
        match self {
            Agent::Builtin(kind) => kind.id,
            Agent::Custom(custom) => &custom.id,
        }
    }

    /// Display name (the spelling saved in a thread's `agent`).
    pub fn label(&self) -> &str {
        match self {
            Agent::Builtin(kind) => kind.label,
            Agent::Custom(custom) => &custom.label,
        }
    }

    pub fn builtin(&self) -> Option<&'static AgentKind> {
        match self {
            Agent::Builtin(kind) => Some(kind),
            Agent::Custom(_) => None,
        }
    }

    pub fn custom(&self) -> Option<&CustomAgent> {
        match self {
            Agent::Builtin(_) => None,
            Agent::Custom(custom) => Some(custom),
        }
    }

    /// Brand rendering `(svg path, monogram, background color)`. Added agents use name initials on a single-color background.
    pub fn brand(&self) -> (Option<&'static str>, String, u32) {
        match self {
            Agent::Builtin(kind) => {
                let (icon, monogram, color) = kind.brand();
                (icon, monogram.to_string(), color)
            }
            Agent::Custom(custom) => (None, monogram_for(&custom.label), CUSTOM_BRAND_COLOR),
        }
    }

    /// Whether a binary must be downloaded before launch (a binary added locally or from the registry whose version hasn't
    /// been placed yet). Only checks the filesystem. If true, the caller uses [`Self::deploy_command`] in the background.
    pub fn needs_deploy(&self, host: &dyn Host, registry: Option<&Registry>) -> bool {
        let _ = host;
        match self {
            Agent::Custom(custom) => custom.needs_deploy(registry),
            _ => false,
        }
    }

    /// Download, verify, extract, and place the binary, then return the launch command (**blocking, network**. Call in the background).
    /// Returns [`LaunchError::NotDeployed`] for agents that don't need placement.
    pub fn deploy_command(
        &self,
        cwd: impl Into<PathBuf>,
        registry: Option<&Registry>,
    ) -> Result<(AgentCommand, DeployOutcome)> {
        match self {
            Agent::Custom(custom) => Ok(custom.deploy_command(cwd.into(), registry)?),
            Agent::Builtin(_) => Err(LaunchError::NotDeployed.into()),
        }
    }

    /// Determine the launch command. Built-ins use [`AgentKind::resolve_command_on`] (settings → registry →
    /// built-in catalog). Added agents build from their own launch spec (they don't read `settings` — an added agent is
    /// itself created from the same `agent_servers.<id>`). The three return states match built-ins too.
    pub fn resolve_command_on(
        &self,
        host: &dyn Host,
        cwd: impl Into<PathBuf>,
        settings: Option<&AgentOverride>,
        registry: Option<&crate::registry::Registry>,
    ) -> Result<Option<AgentCommand>> {
        match self {
            Agent::Builtin(kind) => kind.resolve_command_on(host, cwd, settings, registry),
            Agent::Custom(custom) => custom.command_on(host, cwd.into(), registry).map(Some),
        }
    }
}

/// Initials of a name (up to two word-initial letters, uppercase). `?` if there are no words. Monogram for added agents
/// (the same one is shown in settings, thread tabs, and pills).
pub fn monogram_for(label: &str) -> String {
    let initials: String = label
        .split(|character: char| character.is_whitespace() || character == '-' || character == '_')
        .filter_map(|word| word.chars().find(|character| character.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    }
}

/// List of selectable agents (built-ins + settings-added ones). Cheap to clone (contents are `Arc`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentCatalog {
    customs: Arc<Vec<Arc<CustomAgent>>>,
}

impl AgentCatalog {
    /// Build the list from a settings copy. Built-in ids override (not new agents); display names are
    /// offset to avoid collisions. Entries that still collide (a name identical down to the id already exists) are left out.
    ///
    /// Names come in the order `name` → registry name (for registry-added entries) → id. `registry` is used only to look up
    /// a name (the list can be built without it). Registry entries for built-in agents
    /// (e.g., `claude-acp`) are skipped — avoid listing the same agent twice with a different launch.
    pub fn new(specs: Vec<CustomAgentSpec>, registry: Option<&Registry>) -> Self {
        let mut taken: Vec<String> = AGENTS.iter().map(|agent| agent.label.to_string()).collect();
        let mut customs = Vec::new();
        for spec in specs {
            if spec.id.trim().is_empty() || AGENTS.iter().any(|agent| agent.id == spec.id) {
                continue;
            }
            let from_registry = matches!(spec.launch, CustomLaunch::Registry { .. });
            if from_registry && builtin_for_registry_id(&spec.id).is_some() {
                eprintln!(
                    "{} is a registry entry for a built-in agent, so it isn't added to the list",
                    spec.id
                );
                continue;
            }
            let registry_name = registry
                .filter(|_| from_registry)
                .and_then(|registry| registry.agent(&spec.id))
                .map(|entry| entry.name.clone());
            let base = spec
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .or(registry_name)
                .unwrap_or_else(|| spec.id.clone());
            let label = if taken.contains(&base) {
                format!("{base} ({})", spec.id)
            } else {
                base
            };
            if taken.contains(&label) {
                eprintln!(
                    "agent {}'s display name {label} collides with another, so it isn't added to the list",
                    spec.id
                );
                continue;
            }
            taken.push(label.clone());
            customs.push(Arc::new(CustomAgent {
                id: spec.id,
                label,
                launch: spec.launch,
            }));
        }
        Self {
            customs: Arc::new(customs),
        }
    }

    /// Added agents (in settings order).
    pub fn customs(&self) -> &[Arc<CustomAgent>] {
        &self.customs
    }

    /// All agents (built-ins first, then added ones).
    pub fn agents(&self) -> Vec<Agent> {
        AGENTS
            .iter()
            .map(Agent::Builtin)
            .chain(self.customs.iter().cloned().map(Agent::Custom))
            .collect()
    }

    /// All display names (same order as [`Self::agents`]).
    pub fn labels(&self) -> Vec<String> {
        self.agents()
            .iter()
            .map(|agent| agent.label().to_string())
            .collect()
    }

    /// Look up by display name (built-ins → added agents' display names → added agents' ids).
    pub fn by_label(&self, label: &str) -> Option<Agent> {
        if let Some(kind) = AgentKind::by_label(label) {
            return Some(Agent::Builtin(kind));
        }
        self.customs
            .iter()
            .find(|custom| custom.label == label)
            .or_else(|| self.customs.iter().find(|custom| custom.id == label))
            .cloned()
            .map(Agent::Custom)
    }

    /// Look up by settings id.
    pub fn by_id(&self, id: &str) -> Option<Agent> {
        if let Some(kind) = AGENTS.iter().find(|agent| agent.id == id) {
            return Some(Agent::Builtin(kind));
        }
        self.customs
            .iter()
            .find(|custom| custom.id == id)
            .cloned()
            .map(Agent::Custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use host::LocalHost;

    fn command(id: &str, name: Option<&str>, command: &str) -> CustomAgentSpec {
        CustomAgentSpec {
            id: id.to_string(),
            name: name.map(str::to_string),
            launch: CustomLaunch::Command {
                command: command.to_string(),
                args: vec!["--acp".to_string()],
                env: [("DSH_MODEL".to_string(), "fast".to_string())]
                    .into_iter()
                    .collect(),
            },
        }
    }

    fn from_registry(id: &str, name: Option<&str>) -> CustomAgentSpec {
        CustomAgentSpec {
            id: id.to_string(),
            name: name.map(str::to_string),
            launch: CustomLaunch::Registry {
                env: [("PI_MODEL".to_string(), "glm".to_string())]
                    .into_iter()
                    .collect(),
            },
        }
    }

    /// Registry samples (npx-only pi, binary-only amp, uvx-only fast-agent, and built-in claude).
    fn sample_registry() -> Registry {
        crate::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"pi",
               "distribution":{"npx":{"package":"pi-acp@0.0.34","args":["--acp"],
                                      "env":{"FROM_REGISTRY":"1"}}}},
              {"id":"amp-acp","name":"Amp","version":"0.9.0","description":"amp",
               "distribution":{"binary":{"darwin-aarch64":{"archive":"https://example.invalid/a.tar.gz",
                                                           "cmd":"./amp-acp"}}}},
              {"id":"fast-agent","name":"fast-agent","version":"0.10.1","description":"fast",
               "distribution":{"uvx":{"package":"fast-agent-acp==0.10.1"}}},
              {"id":"claude-acp","name":"Claude Agent","version":"99.0.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@99.0.0"}}}
            ]}"#,
        )
        .expect("can read the sample")
    }

    /// H1: a new id in `agent_servers` appears in the list. Without a name, use the id; built-in ids override
    /// (don't grow the list), and names matching a built-in are offset.
    #[test]
    fn custom_agents_join_the_list() {
        let catalog = AgentCatalog::new(
            vec![
                command("dsh", Some("DeepSeek Harness"), "dsh-acp"),
                command("pi", None, "pi-acp"),
                command("codex", Some("Another Codex"), "codex-acp"),
                command("my-codex", Some("Codex"), "codex-acp"),
                command("blank", Some("  "), "blank-acp"),
            ],
            None,
        );
        let labels = catalog.labels();
        assert_eq!(&labels[..AGENTS.len()], crate::AGENT_LABELS);
        assert_eq!(
            &labels[AGENTS.len()..],
            ["DeepSeek Harness", "pi", "Codex (my-codex)", "blank"]
        );
        assert_eq!(
            catalog
                .by_label("Codex")
                .map(|agent| agent.id().to_string()),
            Some("codex".to_string()),
            "a built-in override stays a built-in"
        );
        let dsh = catalog.by_label("DeepSeek Harness").expect("can look up by name");
        assert_eq!(dsh.id(), "dsh");
        assert!(dsh.builtin().is_none());
        // Even if `name` is added later, threads that remembered the id don't lose their agent.
        assert_eq!(catalog.by_label("dsh"), Some(dsh.clone()));
        assert_eq!(catalog.by_id("dsh"), Some(dsh));
        assert_eq!(
            catalog
                .by_id("claude")
                .map(|agent| agent.label().to_string()),
            Some("Claude Code".to_string())
        );
        assert!(catalog.by_label("Unknown").is_none());
    }

    /// H2: names of registry-added entries are `name` → registry name → id. Registry entries for built-in agents
    /// (claude-acp) aren't listed twice.
    #[test]
    fn registry_agents_are_named_from_the_registry() {
        let registry = sample_registry();
        let catalog = AgentCatalog::new(
            vec![
                from_registry("pi-acp", None),
                from_registry("amp-acp", Some("Amp (work)")),
                from_registry("unknown-acp", None),
                from_registry("claude-acp", None),
            ],
            Some(&registry),
        );
        let labels: Vec<&str> = catalog
            .customs()
            .iter()
            .map(|custom| custom.label.as_str())
            .collect();
        assert_eq!(labels, vec!["pi ACP", "Amp (work)", "unknown-acp"]);
        assert!(builtin_for_registry_id("claude-acp").is_some());
        assert!(builtin_for_registry_id("pi-acp").is_none());
    }

    #[test]
    fn a_custom_agent_gets_a_monogram_from_its_name() {
        let catalog = AgentCatalog::new(
            vec![command("dsh", Some("DeepSeek Harness"), "dsh-acp")],
            None,
        );
        let dsh = catalog.by_id("dsh").expect("exists");
        assert_eq!(dsh.brand(), (None, "DH".to_string(), CUSTOM_BRAND_COLOR));
        assert_eq!(monogram_for("pi-acp"), "PA");
        assert_eq!(monogram_for("amp"), "A");
        assert_eq!(monogram_for("  "), "?");
    }

    /// Launch assembly: own command verbatim, with args and env vars exactly as written.
    /// Names not on PATH are also passed through (the failure shows the cause).
    #[test]
    fn a_custom_command_is_launched_as_written() {
        let catalog = AgentCatalog::new(
            vec![command(
                "dsh",
                Some("DeepSeek Harness"),
                "definitely-not-a-real-agent-xyz",
            )],
            None,
        );
        let agent = catalog.by_id("dsh").expect("exists");
        let resolved = agent
            .resolve_command_on(LocalHost::shared().as_ref(), "/tmp", None, None)
            .expect("an own command can always be built")
            .expect("can build");
        assert!(resolved.path.ends_with("definitely-not-a-real-agent-xyz"));
        assert_eq!(resolved.args, vec!["--acp".to_string()]);
        assert_eq!(
            resolved.env.get("DSH_MODEL").map(String::as_str),
            Some("fast")
        );
        assert_eq!(resolved.cwd, PathBuf::from("/tmp"));
        assert_eq!(
            agent.custom().expect("added agent").plan(None),
            Ok(LaunchPlan::Command { found: false })
        );
    }

    /// H2: an npx entry added from the registry launches npx with the registry version (bounded range) and args,
    /// with the settings' env appended to the registry env. Entries missing from the registry or without a distribution for this machine return a reason.
    #[test]
    fn a_registry_agent_is_launched_from_its_distribution() {
        let registry = sample_registry();
        let catalog = AgentCatalog::new(
            vec![
                from_registry("pi-acp", None),
                from_registry("unknown-acp", None),
            ],
            Some(&registry),
        );
        let pi = catalog.by_id("pi-acp").expect("exists");
        let plan = pi.custom().expect("added agent").plan(Some(&registry));
        if find_in_path("npx").is_some() {
            assert_eq!(
                plan,
                Ok(LaunchPlan::Npx {
                    version: "0.0.34".to_string()
                })
            );
            let resolved = pi
                .resolve_command_on(LocalHost::shared().as_ref(), "/tmp", None, Some(&registry))
                .expect("can build")
                .expect("can build");
            assert_eq!(
                resolved.args,
                vec![
                    "-y".to_string(),
                    "pi-acp@0.0.0 - 0.0.34".to_string(),
                    "--acp".to_string()
                ]
            );
            assert_eq!(
                resolved.env.get("FROM_REGISTRY").map(String::as_str),
                Some("1")
            );
            assert_eq!(
                resolved.env.get("PI_MODEL").map(String::as_str),
                Some("glm")
            );
        } else {
            assert_eq!(plan, Err(LaunchError::NeedsNode));
        }
        let unknown = catalog.by_id("unknown-acp").expect("exists");
        assert_eq!(
            unknown.custom().expect("added agent").plan(Some(&registry)),
            Err(LaunchError::NotInRegistry {
                id: "unknown-acp".to_string()
            })
        );
        let Err(error) =
            unknown.resolve_command_on(LocalHost::shared().as_ref(), "/tmp", None, Some(&registry))
        else {
            panic!("an entry missing from the registry can't be built");
        };
        assert_eq!(
            error.downcast_ref::<LaunchError>(),
            Some(&LaunchError::NotInRegistry {
                id: "unknown-acp".to_string()
            }),
            "the reason reaches the UI as a typed value (the UI words it)"
        );
        // Entries without a binary for this machine (amp as seen from x86_64 Linux) are unusable.
        let amp = CustomAgent {
            id: "amp-acp".to_string(),
            label: "Amp".to_string(),
            launch: CustomLaunch::Registry {
                env: BTreeMap::new(),
            },
        };
        assert_eq!(
            amp.plan_for(Some(&registry), Some("linux-x86_64")),
            Err(LaunchError::NoDistribution {
                platform: Some("linux-x86_64".to_string())
            })
        );
    }

    /// H2-b: binary entries that aren't placed show "will download on first launch" (with checksum availability). When placed,
    /// they launch with registry args/env plus the settings' env. Only if the new version **couldn't be downloaded** do they use the older local version;
    /// a verification failure does not trigger a fallback.
    #[test]
    fn a_registry_binary_is_deployed_before_it_starts() {
        let Some(platform) = crate::registry::platform_key() else {
            return; // don't pick a binary on platforms without a registry key
        };
        let registry = crate::registry::parse(&format!(
            r#"{{"version":"1.0.0","agents":[
              {{"id":"amp-acp","name":"Amp","version":"0.9.0","description":"amp",
                "distribution":{{"binary":{{"{platform}":{{
                  "archive":"https://example.invalid/amp-acp","cmd":"./amp-acp",
                  "args":["acp"],"env":{{"FROM_REGISTRY":"1"}},"sha256":"{}"}}}}}}}}
            ]}}"#,
            "0".repeat(64)
        ))
        .expect("can read the sample");
        let amp = CustomAgent {
            id: "amp-acp".to_string(),
            label: "Amp".to_string(),
            launch: CustomLaunch::Registry {
                env: [("AMP_API_KEY".to_string(), "k".to_string())]
                    .into_iter()
                    .collect(),
            },
        };
        let root = std::env::temp_dir().join(format!(
            "mycoder-custom-binary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        assert_eq!(
            amp.plan_in(Some(&registry), Some(platform), Some(&root), &find_in_path),
            Ok(LaunchPlan::Binary {
                version: "0.9.0".to_string(),
                deployed: false,
                verified: true,
            }),
            "not yet placed; can be checked with sha256"
        );

        // Once placed, launch with the placed command plus registry args/env and settings env.
        let placed = root.join("placed-amp-acp");
        std::fs::create_dir_all(&root).expect("can create the location");
        std::fs::write(
            &placed,
            "#!/bin/sh
",
        )
        .expect("can write");
        let (command, outcome) = amp
            .deploy_command_in(&root, PathBuf::from("/tmp"), Some(&registry), |target| {
                assert_eq!(target.version, "0.9.0");
                assert_eq!(target.platform, platform);
                Ok(Deployed {
                    command: placed.clone(),
                    verified: true,
                    version: "0.9.0".to_string(),
                })
            })
            .expect("can place");
        assert_eq!(command.path, placed);
        assert_eq!(command.args, vec!["acp".to_string()]);
        assert_eq!(
            command.env.get("FROM_REGISTRY").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            command.env.get("AMP_API_KEY").map(String::as_str),
            Some("k")
        );
        assert_eq!(
            outcome,
            DeployOutcome {
                version: "0.9.0".to_string(),
                verified: true,
                fallback_from: None,
            }
        );

        // If the new version can't be downloaded, launch the older version placed locally.
        let older = crate::registry::BinaryDistribution {
            archive: "https://example.invalid/amp-acp".to_string(),
            cmd: "./amp-acp".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            sha256: None,
        };
        BinaryTarget {
            id: "amp-acp",
            version: "0.8.0",
            platform,
            distribution: &older,
        }
        .deploy_with(&root, |_url: &str, destination: &Path| {
            std::fs::write(
                destination,
                "#!/bin/sh
",
            )
            .map_err(|error| DeployError::Io(error.to_string()))
        })
        .expect("can place the old version");
        let offline = |_: &BinaryTarget<'_>| {
            Err(DeployError::Download {
                url: "https://example.invalid/amp-acp".to_string(),
                reason: "offline".to_string(),
            })
        };
        let (command, outcome) = amp
            .deploy_command_in(&root, PathBuf::from("/tmp"), Some(&registry), offline)
            .expect("launch with the local version");
        assert!(command.path.starts_with(root.join("amp-acp/0.8.0")));
        assert_eq!(outcome.version, "0.8.0");
        assert_eq!(outcome.fallback_from.as_deref(), Some("0.9.0"));
        assert!(!outcome.verified, "the old version had no verification value");

        // A verification failure doesn't trigger a fallback (never silently run a mismatched binary).
        let mismatch = |_: &BinaryTarget<'_>| {
            Err(DeployError::ChecksumMismatch {
                expected: "a".to_string(),
                actual: "b".to_string(),
            })
        };
        match amp.deploy_command_in(&root, PathBuf::from("/tmp"), Some(&registry), mismatch) {
            Err(LaunchError::Deploy(DeployError::ChecksumMismatch { .. })) => {}
            Err(other) => panic!("return the verification failure as-is: {other:?}"),
            Ok(_) => panic!("return the verification failure as-is (no fallback)"),
        }
        if let Err(error) = std::fs::remove_dir_all(&root) {
            eprintln!("Couldn't remove the test location: {error}");
        }
    }

    /// H2-c: on machines with uv (uvx), uvx entries launch via `uvx <package> <args>`, with the settings' env appended
    /// to the registry env. Without uv, return "uv is required" (mycoder won't install it). On remote hosts,
    /// don't use binaries (binary-only entries return "can't launch remotely").
    #[test]
    fn a_uvx_agent_starts_with_uv_and_asks_for_it_otherwise() {
        let registry = crate::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"fast-agent","name":"fast-agent","version":"0.10.1","description":"",
               "distribution":{"uvx":{"package":"fast-agent-acp==0.10.1","args":["-x"],
                                      "env":{"FAST_AGENT_MODEL":"codexplan"}}}},
              {"id":"amp-acp","name":"Amp","version":"0.9.0","description":"",
               "distribution":{"binary":{"linux-x86_64":{"archive":"https://example.invalid/a.tar.gz",
                                                         "cmd":"./amp-acp"}}}}
            ]}"#,
        )
        .expect("can read the sample");
        let fast = CustomAgent {
            id: "fast-agent".to_string(),
            label: "fast-agent".to_string(),
            launch: CustomLaunch::Registry {
                env: [(
                    "OPENAI_BASE_URL".to_string(),
                    "https://example.invalid/v1".to_string(),
                )]
                .into_iter()
                .collect(),
            },
        };
        let with_uv = |tool: &str| -> Option<PathBuf> {
            (tool == "uvx").then(|| PathBuf::from("/opt/uv/bin/uvx"))
        };
        let without_uv = |_tool: &str| -> Option<PathBuf> { None };
        assert_eq!(
            fast.plan_in(Some(&registry), Some("linux-x86_64"), None, &with_uv),
            Ok(LaunchPlan::Uvx {
                version: "0.10.1".to_string()
            })
        );
        assert_eq!(
            fast.plan_in(Some(&registry), Some("linux-x86_64"), None, &without_uv),
            Err(LaunchError::NeedsUv),
            "guide the user when uv is missing (don't install it)"
        );
        let command = fast
            .command_with(
                PathBuf::from("/tmp"),
                Some(&registry),
                Some("linux-x86_64"),
                &|tool| Ok(with_uv(tool)),
            )
            .expect("can build when uv is present");
        assert_eq!(command.path, PathBuf::from("/opt/uv/bin/uvx"));
        assert_eq!(
            command.args,
            vec!["fast-agent-acp==0.10.1".to_string(), "-x".to_string()]
        );
        assert_eq!(
            command.env.get("FAST_AGENT_MODEL").map(String::as_str),
            Some("codexplan")
        );
        assert_eq!(
            command.env.get("OPENAI_BASE_URL").map(String::as_str),
            Some("https://example.invalid/v1")
        );
        let Err(error) = fast.command_with(
            PathBuf::from("/tmp"),
            Some(&registry),
            Some("linux-x86_64"),
            &|tool| Ok(without_uv(tool)),
        ) else {
            panic!("can't build without uv");
        };
        assert_eq!(
            error.downcast_ref::<LaunchError>(),
            Some(&LaunchError::NeedsUv)
        );
    }

    /// Real launch check: add a fake agent (a Python ACP server) as an "own command" and
    /// drive `initialize` → `session/new` (no prompt is sent).
    #[test]
    fn a_custom_agent_opens_a_session() {
        let Some(python) = find_in_path("python3") else {
            eprintln!("skipping because python3 isn't on PATH");
            return;
        };
        let script = r#"
import json, sys
sys.stdin.reconfigure(encoding='utf-8')
sys.stdout.reconfigure(encoding='utf-8')
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    rid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": 1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "custom-1"}}), flush=True)
"#;
        let catalog = AgentCatalog::new(
            vec![CustomAgentSpec {
                id: "fake".to_string(),
                name: Some("Fake Harness".to_string()),
                launch: CustomLaunch::Command {
                    command: python.to_string_lossy().into_owned(),
                    args: vec!["-c".to_string(), script.to_string()],
                    env: BTreeMap::new(),
                },
            }],
            None,
        );
        let agent = catalog.by_label("Fake Harness").expect("exists");
        let cwd = std::env::temp_dir();
        let resolved = agent
            .resolve_command_on(LocalHost::shared().as_ref(), cwd, None, None)
            .expect("can resolve")
            .expect("can build");
        let opened = futures::executor::block_on(crate::probe_session(
            &resolved,
            // The timeout is an upper bound so tests don't hang; on success we return as soon as we connect. On Windows CI,
            // python startup overlapped parallel tests and exceeded 10 seconds twice (2026-10-02, 10-06).
            std::time::Duration::from_secs(60),
        ));
        assert!(opened, "initialize → session/new succeeds");
    }
}
