//! registry — Read the ACP public agent registry (layer to avoid hard-coding versions).
//!
//! If you burn the package version into `const AGENTS` ([`crate::AGENTS`]), each time you raise the agent by one,
//! mycoder needs to be released. In fact, codex-acp remains at 1.1.14, while upstream reaches 1.8.
//! It was progressing (measured on 2026-09-02). The registry removes this dependency.
//!
//! Obtained from **vendor-neutral public CDN artifacts** from the ACP project itself:
//! `https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`.
//! Since it is not for a specific editor, mycoder can be read as is (39 agents as of 2026-09-02).
//!
//! **Design source**: Have a registry, read disk cache first, leave gaps between networks,
//! The construct  was based on Zed's external agent implementation as a design comparison. The implementation is a public schema and
//! Assembled independently from the public URL according to the type of this crate (the boundaries are
//! `docs/research/acp-agent-registry-notes.md`).
//!
//! Leave the network to `curl` = zero dependence (same style as `workspace::updater`).
//!
//! There are two uses: resolving the built-in 7 npm versions ([`crate::AgentKind::resolve_command`]), and
//! Select and add from all items using "Add agent" in the settings (H2, issue #38, [`crate::custom`]).

use anyhow::{Context as _, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Where to get it. Can be replaced with `MYCODER_ACP_REGISTRY_URL` (for testing/in-house mirror use).
pub const REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// Lower retrieval interval. Newer caches do not see the network.
const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Retrieval timeout (seconds). Upper limit to prevent waiting for startup or setting screen.
const FETCH_TIMEOUT_SECONDS: &str = "30";

/// Agent for one registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub distribution: Distribution,
    /// URL of the brand icon (svg distributed by the registry). mycoder gives priority to stock svg.
    pub icon: Option<String>,
    /// License notation (`MIT` / `proprietary`, etc., as written in the registry). Show on additional screen.
    pub license: Option<String>,
}

/// How to start. There is an item that has both `binary` and `npx`, so select it when solving** ([`RegistryAgent::launch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distribution {
    /// Native binaries by platform (`darwin-aarch64` etc. are the keys).
    pub binary: BTreeMap<String, BinaryDistribution>,
    /// Via npm package (requires node/npx).
    pub npx: Option<NpxDistribution>,
    /// Via PyPI package (requires uv `uvx`).
    pub uvx: Option<UvxDistribution>,
}

/// Distribution format (used to display and search additional screens).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DistributionKind {
    Binary,
    Npx,
    Uvx,
}

impl DistributionKind {
    /// Display and search spelling (same as registry JSON key).
    pub fn as_str(self) -> &'static str {
        match self {
            DistributionKind::Binary => "binary",
            DistributionKind::Npx => "npx",
            DistributionKind::Uvx => "uvx",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryDistribution {
    /// Archive URL (`.tar.gz` / `.zip`, etc.).
    pub archive: String,
    /// Command to launch after expansion (relative path like `./amp-acp`).
    pub cmd: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Archive sha256 (used for verification if listed in the registry).
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpxDistribution {
    /// `pkg@1.2.3` format. Before passing it to npx, change it to the upper limit range with [`crate::bounded_npm_spec`].
    pub package: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UvxDistribution {
    /// `pkg==1.2.3` / `pkg@1.2.3` format (both are accepted as is by `uvx`).
    pub package: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Distribution to use on this machine (chosen by [`RegistryAgent::launch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Native binary for this platform (`platform` is the key in the registry).
    Binary {
        platform: String,
        distribution: BinaryDistribution,
    },
    Npx(NpxDistribution),
    Uvx(UvxDistribution),
}

impl Launch {
    pub fn kind(&self) -> DistributionKind {
        match self {
            Launch::Binary { .. } => DistributionKind::Binary,
            Launch::Npx(_) => DistributionKind::Npx,
            Launch::Uvx(_) => DistributionKind::Uvx,
        }
    }
}

/// Entire registry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registry {
    /// Schema version of the registry itself (`1.0.0`).
    pub version: String,
    pub agents: Vec<RegistryAgent>,
}

impl Registry {
    pub fn agent(&self, id: &str) -> Option<&RegistryAgent> {
        self.agents.iter().find(|agent| agent.id == id)
    }

    /// Search for additional screens (H2). Separate words with spaces, and **all words** contain ID, name, description, distribution type, supported OS,
    /// What is included in one of the licenses (ignoring case). Everything if it's empty. Sort by name.
    pub fn search(&self, query: &str) -> Vec<&RegistryAgent> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(|word| word.to_lowercase())
            .collect();
        let mut found: Vec<&RegistryAgent> = self
            .agents
            .iter()
            .filter(|agent| {
                let haystack = agent.search_text();
                words.iter().all(|word| haystack.contains(word.as_str()))
            })
            .collect();
        found.sort_by_key(|agent| agent.name.to_lowercase());
        found
    }
}

impl RegistryAgent {
    /// Decide how to boot on this machine. **Native binaries are preferred if available**
    /// (because it doesn't depend on node). If not, use npx, otherwise use uvx. If you don't have any of them, `None`.
    pub fn launch(&self) -> Option<Launch> {
        self.launch_for(platform_key())
    }

    /// Body of [`Self::launch`] (you can pass the platform). `None` = don't use binary
    /// (I don't know the platform/start remotely). Select OS/arch by **exact match only**
    /// (There is no substitute for running x86_64 with Rosetta on an aarch64 mac).
    pub fn launch_for(&self, platform: Option<&str>) -> Option<Launch> {
        if let Some((key, binary)) = platform.and_then(|platform| {
            self.distribution
                .binary
                .get_key_value(platform)
                .map(|(key, binary)| (key.clone(), binary.clone()))
        }) {
            return Some(Launch::Binary {
                platform: key,
                distribution: binary,
            });
        }
        if let Some(npx) = &self.distribution.npx {
            return Some(Launch::Npx(npx.clone()));
        }
        self.distribution.uvx.clone().map(Launch::Uvx)
    }

    /// Distribution of npm (**Returns items that also include binary**). The built-in agent is available from npm's registry.
    /// Take only the version and do not change the startup form (PATH / npx). [`Self::launch`] selects binary first, so
    /// Judging by the built-in, it loses track of the npm version since binary was added to the item, and the built-in default
    /// It remains at version 0.73.0 after binary was listed in claude-acp - 2026-11-19.
    pub fn npm(&self) -> Option<&NpxDistribution> {
        self.distribution.npx.as_ref()
    }

    /// Is node/npx required for startup (for explanation of setting screen)?
    pub fn needs_node(&self) -> bool {
        matches!(self.launch(), Some(Launch::Npx(_)))
    }

    /// The type of distribution you have (in the order of binary → npx → uvx).
    pub fn kinds(&self) -> Vec<DistributionKind> {
        let mut kinds = Vec::new();
        if !self.distribution.binary.is_empty() {
            kinds.push(DistributionKind::Binary);
        }
        if self.distribution.npx.is_some() {
            kinds.push(DistributionKind::Npx);
        }
        if self.distribution.uvx.is_some() {
            kinds.push(DistributionKind::Uvx);
        }
        kinds
    }

    /// Platforms with binary distribution (`darwin-aarch64`, etc., sorted by name).
    pub fn binary_platforms(&self) -> Vec<&str> {
        self.distribution
            .binary
            .keys()
            .map(String::as_str)
            .collect()
    }

    /// Target to search for (lowercase). Add OS not only to `darwin` but also to `macos` / `mac`.
    fn search_text(&self) -> String {
        let mut text = format!(
            "{}\n{}\n{}\n{}",
            self.id,
            self.name,
            self.description,
            self.license.as_deref().unwrap_or("")
        );
        for kind in self.kinds() {
            text.push('\n');
            text.push_str(kind.as_str());
        }
        for platform in self.binary_platforms() {
            text.push('\n');
            text.push_str(platform);
            if platform.starts_with("darwin") {
                text.push_str(" macos mac");
            }
        }
        text.to_lowercase()
    }
}

/// Separate npm specifications (`pkg@1.2.3` / `@scope/pkg@1.2.3` / `pkg`) into package name and version (just read).
/// The first `@` is scope, and the version delimiter is the last `@`. The designation without a version is `None`.
pub fn split_npm_spec(spec: &str) -> (&str, Option<&str>) {
    match spec.rfind('@').filter(|index| *index > 0) {
        Some(index) => {
            let version = &spec[index + 1..];
            (&spec[..index], (!version.is_empty()).then_some(version))
        }
        None => (spec, None),
    }
}

/// Platform key for this machine's registry (such as `darwin-aarch64`). If unknown, `None`.
///
/// Registry notation is `<os>-<arch>`, arch is the same vocabulary as Rust's `target_arch`
/// (`aarch64` / `x86_64`). `macos` is sent to `darwin`.
pub fn platform_key() -> Option<&'static str> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        _ => return None,
    };
    // Enumerate combinations to return `&'static str` (format! requires ownership).
    Some(match (os, arch) {
        ("darwin", "aarch64") => "darwin-aarch64",
        ("darwin", "x86_64") => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => return None,
    })
}

/// Parse registry JSON (no IO = testable).
///
/// **Don't throw away the whole thing because of one defect** — `id` / `version` / Silently only for items that lack one of the startup methods
/// Drop. The registry is updated by others, so read with the assumption that it may contain unknown keys or broken items.
pub fn parse(json: &str) -> Result<Registry> {
    let value: serde_json::Value =
        serde_json::from_str(json).context("Unable to read ACP registry JSON")?;
    let version = value
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let agents = value
        .get("agents")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(parse_agent).collect())
        .unwrap_or_default();
    Ok(Registry { version, agents })
}

fn parse_agent(value: &serde_json::Value) -> Option<RegistryAgent> {
    let id = value.get("id")?.as_str()?.to_string();
    let version = value.get("version")?.as_str()?.to_string();
    let distribution = parse_distribution(value.get("distribution")?)?;
    Some(RegistryAgent {
        license: value
            .get("license")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        name: value
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string(),
        description: value
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        icon: value
            .get("icon")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        id,
        version,
        distribution,
    })
}

fn parse_distribution(value: &serde_json::Value) -> Option<Distribution> {
    let binary: BTreeMap<String, BinaryDistribution> = value
        .get("binary")
        .and_then(|v| v.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(platform, entry)| Some((platform.clone(), parse_binary(entry)?)))
                .collect()
        })
        .unwrap_or_default();
    let npx = value.get("npx").and_then(parse_npx);
    let uvx = value.get("uvx").and_then(parse_uvx);
    // Items that do not have any startup method cannot be used (items with empty distribution or unknown shapes).
    if binary.is_empty() && npx.is_none() && uvx.is_none() {
        return None;
    }
    Some(Distribution { binary, npx, uvx })
}

fn parse_binary(value: &serde_json::Value) -> Option<BinaryDistribution> {
    Some(BinaryDistribution {
        archive: value.get("archive")?.as_str()?.to_string(),
        cmd: value.get("cmd")?.as_str()?.to_string(),
        args: string_array(value.get("args")),
        env: string_map(value.get("env")),
        sha256: value
            .get("sha256")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    })
}

fn parse_npx(value: &serde_json::Value) -> Option<NpxDistribution> {
    Some(NpxDistribution {
        package: value.get("package")?.as_str()?.to_string(),
        args: string_array(value.get("args")),
        env: string_map(value.get("env")),
    })
}

fn parse_uvx(value: &serde_json::Value) -> Option<UvxDistribution> {
    Some(UvxDistribution {
        package: value.get("package")?.as_str()?.to_string(),
        args: string_array(value.get("args")),
        env: string_map(value.get("env")),
    })
}

fn string_array(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn string_map(value: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    value
        .and_then(|v| v.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(key, item)| Some((key.clone(), item.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Location of cache file (determined by `paths`).
pub fn cache_path() -> Option<PathBuf> {
    paths::acp_registry_cache()
}

/// Read the disk cache. If not, `None` (this is the only thing you see at startup = no waiting for the network).
pub fn load_cached() -> Option<Registry> {
    let path = cache_path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    parse(&text).ok()
}

/// Is the cache older than (or absent) [`REFRESH_INTERVAL`]?
pub fn is_stale() -> bool {
    let Some(path) = cache_path() else {
        return false; // I don't have a place to store it = I can't cache it, so I don't go get it
    };
    let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
        return true; // Not retrieved
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age >= REFRESH_INTERVAL)
        .unwrap_or(true) // The clock has been rewound = treat it as old and start again
}

/// Get the registry and write it to the cache (**call in the background**. blocking + network).
///
/// Writing is replaced via a temporary file in the same directory. Even if it falls in the middle, the broken JSON will be
/// Not cached (prevents next `load_cached` from silently returning empty).
pub fn fetch_and_cache() -> Result<Registry> {
    let url =
        std::env::var("MYCODER_ACP_REGISTRY_URL").unwrap_or_else(|_| REGISTRY_URL.to_string());
    let output = child_process::command("curl")
        .args([
            "-fsSL",
            "--max-time",
            FETCH_TIMEOUT_SECONDS,
            "-H",
            "User-Agent: mycoder",
            &url,
        ])
        .output()
        .context("Can't run curl")?;
    anyhow::ensure!(
        output.status.success(),
        "ACP \u{30ec}\u{30b8}\u{30b9}\u{30c8}\u{30ea}\u{3092}\u{53d6}\u{5f97}\u{3067}\u{304d}\u{306a}\u{3044}: {url}"
    );
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // Parse first = do not leave corrupted responses in cache.
    let registry = parse(&text)?;
    if let Some(path) = cache_path() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .context("Unable to create registry cache destination")?;
        }
        let staging = path.with_extension("json.tmp");
        std::fs::write(&staging, &text).context("Unable to write registry cache")?;
        std::fs::rename(&staging, &path).context("Unable to replace registry cache")?;
    }
    Ok(registry)
}

/// If it's old, replace it. If not, **return cache** (works even without network).
pub fn refresh_if_stale() -> Option<Registry> {
    if is_stale() {
        if let Ok(registry) = fetch_and_cache() {
            return Some(registry);
        }
    }
    load_cached()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal JSON in the same format as the real registry (npx format / binary format / broken items).
    const SAMPLE: &str = r#"{
      "version": "1.0.0",
      "agents": [
        {
          "id": "claude-acp", "name": "Claude Code", "version": "0.73.0",
          "description": "…",
          "distribution": { "npx": { "package": "@agentclientprotocol/claude-agent-acp@0.73.0" } },
          "icon": "https://example.invalid/claude.svg"
        },
        {
          "id": "amp-acp", "name": "Amp", "version": "0.9.0", "description": "…",
          "distribution": { "binary": {
            "darwin-aarch64": { "archive": "https://example.invalid/a.tar.gz", "cmd": "./amp-acp",
                                "sha256": "abc" },
            "linux-x86_64":   { "archive": "https://example.invalid/b.tar.gz", "cmd": "./amp-acp" }
          } }
        },
        {
          "id": "fast-agent", "name": "fast-agent", "version": "0.10.1",
          "description": "multi-provider", "license": "Apache 2.0",
          "distribution": { "uvx": { "package": "fast-agent-acp==0.10.1", "args": ["-x"],
                                     "env": { "FAST_AGENT_MODEL": "codexplan" } } }
        },
        { "id": "no-distribution", "version": "1.0.0", "distribution": {} },
        { "name": "id \u304c\u7121\u3044", "version": "1.0.0", "distribution": { "npx": { "package": "x@1" } } }
      ]
    }"#;

    #[test]
    fn parses_every_distribution_shape() {
        let registry = parse(SAMPLE).expect("Can be parsed");
        assert_eq!(registry.version, "1.0.0");
        // Items without activation method and items without id will be dropped = only 3 items will remain.
        assert_eq!(registry.agents.len(), 3);
        let fast = registry
            .agent("fast-agent")
            .expect("Also read uvx only items");
        let uvx = fast.distribution.uvx.as_ref().expect("uvx");
        assert_eq!(uvx.package, "fast-agent-acp==0.10.1");
        assert_eq!(uvx.args, vec!["-x".to_string()]);
        assert_eq!(fast.license.as_deref(), Some("Apache 2.0"));
        assert_eq!(fast.kinds(), vec![DistributionKind::Uvx]);

        let claude = registry.agent("claude-acp").expect("claude-acp exists");
        assert_eq!(claude.name, "Claude Code");
        assert!(claude.distribution.binary.is_empty());
        assert_eq!(
            claude
                .distribution
                .npx
                .as_ref()
                .map(|npx| npx.package.as_str()),
            Some("@agentclientprotocol/claude-agent-acp@0.73.0")
        );

        let amp = registry.agent("amp-acp").expect("amp-acp exists");
        assert_eq!(amp.distribution.binary.len(), 2);
        assert_eq!(
            amp.distribution.binary["darwin-aarch64"].sha256.as_deref(),
            Some("abc")
        );
        // Don't drop platforms that don't have sha256 (just omit validation).
        assert!(amp.distribution.binary["linux-x86_64"].sha256.is_none());
    }

    /// An item that lists both binary and npx (the current form of claude-acp). I choose binary to boot this machine, but
    /// The npm distribution of built-in versions is visible.
    #[test]
    fn npm_distribution_is_reachable_when_a_binary_is_also_listed() {
        let registry = parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"claude-acp","name":"Claude Agent","version":"0.108.1","description":"",
               "distribution":{
                 "binary":{"darwin-aarch64":{"archive":"https://example.invalid/claude.zip",
                                             "cmd":"./claude-agent-acp"}},
                 "npx":{"package":"@agentclientprotocol/claude-agent-acp@0.108.1"}}}
            ]}"#,
        )
        .expect("Can be parsed");
        let claude = registry.agent("claude-acp").expect("There is");
        assert!(matches!(
            claude.launch_for(Some("darwin-aarch64")),
            Some(Launch::Binary { .. })
        ));
        assert_eq!(
            claude.npm().map(|npx| npx.package.as_str()),
            Some("@agentclientprotocol/claude-agent-acp@0.108.1")
        );
        // Items without npm distribution remain absent (binary-only items are not treated as npm).
        let sample = parse(SAMPLE).expect("Can be parsed");
        assert!(sample.agent("amp-acp").expect("There is").npm().is_none());
    }

    #[test]
    fn npx_agent_needs_node_binary_agent_does_not() {
        let registry = parse(SAMPLE).expect("Can be parsed");
        assert!(registry.agent("claude-acp").expect("There is").needs_node());
        // Do not require node on platforms where binary exists.
        if platform_key().is_some_and(|key| key == "darwin-aarch64" || key == "linux-x86_64") {
            assert!(!registry.agent("amp-acp").expect("There is").needs_node());
        }
    }

    /// How to choose OS / arch: binary that exactly matches the key of this machine → If not, npx → uvx.
    /// If you don't know the key (starting remotely), do not select binary.
    #[test]
    fn a_binary_is_chosen_for_the_exact_platform_only() {
        let registry = parse(SAMPLE).expect("Can be parsed");
        let amp = registry.agent("amp-acp").expect("There is");
        match amp.launch_for(Some("darwin-aarch64")) {
            Some(Launch::Binary {
                platform,
                distribution,
            }) => {
                assert_eq!(platform, "darwin-aarch64");
                assert_eq!(distribution.archive, "https://example.invalid/a.tar.gz");
            }
            other => panic!("Select binary for darwin-aarch64: {other:?}"),
        }
        // There is no x86_64 for mac = do not substitute with aarch64 (npx is also not available, so it cannot be used).
        assert_eq!(amp.launch_for(Some("darwin-x86_64")), None);
        assert_eq!(
            amp.launch_for(None),
            None,
            "\u{30ad}\u{30fc}\u{304c}\u{5206}\u{304b}\u{3089}\u{306a}\u{3051}\u{308c}\u{3070} binary \u{306f}\u{7121}\u{3044}"
        );
        let claude = registry.agent("claude-acp").expect("There is");
        assert!(matches!(
            claude.launch_for(Some("darwin-aarch64")),
            Some(Launch::Npx(_))
        ));
        let fast = registry.agent("fast-agent").expect("There is");
        assert_eq!(
            fast.launch_for(Some("linux-x86_64"))
                .map(|launch| launch.kind()),
            Some(DistributionKind::Uvx)
        );
        assert_eq!(
            amp.binary_platforms(),
            vec!["darwin-aarch64", "linux-x86_64"]
        );
    }

    /// Additional screen search: Only items where all words match somewhere, ignore case, sort by name.
    #[test]
    fn the_registry_is_searched_by_every_word() {
        let registry = parse(SAMPLE).expect("Can be parsed");
        let names = |query: &str| -> Vec<String> {
            registry
                .search(query)
                .iter()
                .map(|agent| agent.id.clone())
                .collect()
        };
        assert_eq!(names(""), vec!["amp-acp", "claude-acp", "fast-agent"]);
        assert_eq!(names("AMP"), vec!["amp-acp"]);
        assert_eq!(names("binary linux"), vec!["amp-acp"]);
        assert_eq!(
            names("macos"),
            vec!["amp-acp"],
            "darwin \u{306f} macos \u{3067}\u{3082}\u{5f53}\u{305f}\u{308b}"
        );
        assert_eq!(names("uvx apache"), vec!["fast-agent"]);
        assert_eq!(names("npx claude"), vec!["claude-acp"]);
        assert!(
            names("npx amp").is_empty(),
            "Only those that match all the words"
        );
    }

    #[test]
    fn npm_specs_split_into_name_and_version() {
        assert_eq!(
            split_npm_spec("@agentclientprotocol/claude-agent-acp@0.84.0"),
            ("@agentclientprotocol/claude-agent-acp", Some("0.84.0"))
        );
        assert_eq!(split_npm_spec("pi-acp@0.0.34"), ("pi-acp", Some("0.0.34")));
        assert_eq!(split_npm_spec("opencode-ai"), ("opencode-ai", None));
        assert_eq!(split_npm_spec("@scope/name"), ("@scope/name", None));
        assert_eq!(split_npm_spec("name@"), ("name", None));
    }

    #[test]
    fn broken_json_is_an_error_not_a_panic() {
        assert!(parse("{ not json").is_err());
        // JSON without agents does not result in an "empty registry" error (makes it resistant to schema expansion).
        let empty = parse(r#"{"version":"1.0.0"}"#).expect("Readable");
        assert!(empty.agents.is_empty());
    }

    #[test]
    fn platform_key_is_known_on_supported_targets() {
        // This will definitely be solved on 3 OS × 2 arch with CI running.
        if matches!(std::env::consts::OS, "macos" | "linux" | "windows")
            && matches!(std::env::consts::ARCH, "aarch64" | "x86_64")
        {
            assert!(platform_key().is_some());
        }
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Parse through the cached **actual** registry (to notice if the shape changes).
    ///
    /// The contents will be updated by someone else, so **do not rely on specific IDs or numbers** (if you do
    /// CI turns red if upstream deletes just one agent). What you see is
    /// There are only three things: be able to read, have at least one item, and have a method for starting each item.
    /// Silently skips in an environment where there is no cache (such as the first CI).
    #[test]
    fn cached_registry_still_parses() {
        let Some(path) = cache_path() else { return };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let registry = parse(&text).expect("Can parse the real registry");
        assert!(
            !registry.agents.is_empty(),
            "\u{30a8}\u{30fc}\u{30b8}\u{30a7}\u{30f3}\u{30c8}\u{304c} 1 \u{4ef6}\u{3082}\u{8aad}\u{3081}\u{3066}\u{3044}\u{306a}\u{3044}\u{ff08}\u{30b9}\u{30ad}\u{30fc}\u{30de}\u{304c}\u{5909}\u{308f}\u{3063}\u{305f}\u{53ef}\u{80fd}\u{6027}\u{ff09}"
        );
        for agent in &registry.agents {
            assert!(!agent.id.is_empty(), "Items without ids remain");
            assert!(
                !agent.kinds().is_empty(),
                "{}: \u{8d77}\u{52d5}\u{65b9}\u{6cd5}\u{306e}\u{7121}\u{3044}\u{9805}\u{76ee}\u{304c}\u{843d}\u{3068}\u{3055}\u{308c}\u{3066}\u{3044}\u{306a}\u{3044}",
                agent.id
            );
        }
    }
}

#[cfg(test)]
mod fetch_tests {
    // Ignored test: fetches the real registry over the network (cdn.agentclientprotocol.com).
    // Opt-in only: cargo test -p acp_client --lib registry::fetch_tests::fetches_and_caches_the_real_registry -- --ignored
    use super::*;

    #[test]
    #[ignore = "\u{30cd}\u{30c3}\u{30c8}\u{30ef}\u{30fc}\u{30af}\u{3078}\u{51fa}\u{308b}\u{ff08}cdn.agentclientprotocol.com\u{ff09}"]
    fn fetches_and_caches_the_real_registry() {
        let registry = fetch_and_cache().expect("You can get the registry.");
        println!(
            "  \u{53d6}\u{5f97}: version={} / {} agents",
            registry.version,
            registry.agents.len()
        );
        assert!(!registry.agents.is_empty());
        // The cache is written and can be read back.
        let cached = load_cached().expect("cache can be read back");
        assert_eq!(cached.agents.len(), registry.agents.len());
        // It's a collection, so it's not stale.
        assert!(
            !is_stale(),
            "It is determined to be stale immediately after acquisition."
        );
        println!(" Cache: {}", cache_path().expect("path").display());
    }
}
