//! setup — one "Install" action in settings installs agents behind the scenes and walks through login (2026-10-19, #69).
//!
//! Previously we told people to run an "install globally with npm" command in a terminal. Windows machines usually have no
//! Node.js, and first-timers had too many hurdles: winget, administrator confirmation (UAC), PowerShell execution policy,
//! and how to read a terminal. VS Code's Claude Code / Codex extensions and Zed ship their own runtime and handle login
//! with a button → browser. Do the same here:
//!
//! 1. **Node.js** — use a usable version on the machine (at least [`NODE_MIN_MAJOR`]); otherwise download the official build
//!    ([`NODE_VERSION`]) into mycoder's toolbox ([`paths::toolchain_dir`]) and **verify it against the SHA-256 written
//!    in this source** before unpacking.
//! 2. **Agent CLI** — `npm install -g --prefix <toolbox>/npm` (only inside mycoder; do not touch the machine-wide npm
//!    or PATH. The toolbox is appended to PATH at startup — `host::append_toolchain_to_path`).
//! 3. **ACP adapter** — preinstall the version used at startup (registry version) into mycoder's location
//!    (the first thread should not wait for a several-hundred-MB download; `install::preinstall`).
//! 4. **Login** ([`LoginSession`]) — start the CLI login in the background. The CLI opens its own browser.
//!    Codex handles it locally and finishes automatically. Claude Code requires pasting the code shown in the browser
//!    (passed from mycoder's input to the CLI's stdin).
//!
//! Record what happened in `logs/agent-setup.log` and show the last few lines on screen on failure.

use super::*;
use std::io::{Read as _, Write as _};
use std::process::{Child, ChildStdin};
use std::sync::{Arc, Mutex};

/// Node.js version downloaded by mycoder (LTS). When bumping it, also rewrite the SHA-256 below from the official
/// `SHASUMS256.txt` (https://nodejs.org/dist/v<version>/SHASUMS256.txt).
pub const NODE_VERSION: &str = "24.22.0";

/// Minimum version of the machine's Node.js to use directly (older versions are installed into mycoder's toolbox).
pub const NODE_MIN_MAJOR: u32 = 20;

/// Official distribution per platform (`node-v<version>-<name>`) and its SHA-256.
const NODE_ARCHIVES: [(&str, &str, &str); 6] = [
    (
        "windows-x86_64",
        "win-x64.zip",
        "f9683a19877e12a9b167305c8db71040d812876359de21f0d2e97c3f321f80c3",
    ),
    (
        "windows-aarch64",
        "win-arm64.zip",
        "3a5c209a5bc59e65b3bc0fa13ed5e166a26bd3d55332847f498b76b037408d61",
    ),
    (
        "macos-aarch64",
        "darwin-arm64.tar.gz",
        "6a9724d9b50a5f22b4816cded441b5a8d9ddae546191a5e5b7efa5a5e2ee26d5",
    ),
    (
        "macos-x86_64",
        "darwin-x64.tar.gz",
        "495e3f273c645f3c4677d438304cdfc701729ea5dec5728f5c8e76a2dece4b91",
    ),
    (
        "linux-x86_64",
        "linux-x64.tar.gz",
        "28ea0a438de9a13bd7891fd758eee6c7819ee8af5442dfd8d45bd65e56d4228c",
    ),
    (
        "linux-aarch64",
        "linux-arm64.tar.gz",
        "b7e7991d5407815adfa74a2a9cd4db683552c8ce32ff4a295c22e972849c3f5d",
    ),
];

/// Timeout for installing via npm (generous, since the first run downloads hundreds of MB).
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Number of log lines to show on screen on failure.
const LOG_TAIL_LINES: usize = 6;

/// Current stage (the content of "Installing…" in the UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStage {
    /// Check or download Node.js.
    Node,
    /// Install the agent CLI.
    Agent,
    /// Install the ACP adapter.
    Adapter,
}

/// Why installation failed (one line for the UI and the last few log lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupError {
    pub message: String,
    pub log_tail: Vec<String>,
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// One official Node.js distribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeArchive {
    /// File name (e.g. `node-v24.22.0-win-x64.zip`).
    pub file: String,
    /// Top-level folder inside (`node-v24.22.0-win-x64`).
    pub folder: String,
    pub sha256: &'static str,
}

impl NodeArchive {
    pub fn url(&self) -> String {
        format!("https://nodejs.org/dist/v{NODE_VERSION}/{}", self.file)
    }
}

/// Node.js distribution for this platform (`None` for unsupported combinations).
pub fn node_archive() -> Option<NodeArchive> {
    node_archive_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn node_archive_for(os: &str, arch: &str) -> Option<NodeArchive> {
    let key = format!("{os}-{arch}");
    let (_, suffix, sha256) = NODE_ARCHIVES
        .iter()
        .find(|(platform, _, _)| *platform == key)?;
    let file = format!("node-v{NODE_VERSION}-{suffix}");
    let folder = file
        .strip_suffix(".zip")
        .or_else(|| file.strip_suffix(".tar.gz"))?
        .to_string();
    Some(NodeArchive {
        file,
        folder,
        sha256,
    })
}

/// Major version from `node --version` output (`v24.22.0`).
fn node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Whether that node is a usable version (launch and ask `--version`; call from the background).
fn node_is_recent(node: &Path) -> bool {
    child_process::command(node)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| node_major(&String::from_utf8_lossy(&output.stdout)))
        .is_some_and(|major| major >= NODE_MIN_MAJOR)
}

/// node in mycoder's toolbox (may not exist).
pub fn managed_node() -> Option<PathBuf> {
    let directory = host::toolchain_search_dirs().into_iter().next()?;
    Some(directory.join("node"))
}

/// npm location in mycoder's toolbox (target of `npm install -g --prefix`).
pub fn npm_prefix() -> Option<PathBuf> {
    Some(paths::toolchain_dir()?.join("npm"))
}

/// Usable node (machine's first, then mycoder's toolbox; `None` if absent). Call from the background.
pub fn usable_node() -> Option<PathBuf> {
    host::refresh_search_path();
    find_in_path("node")
        .filter(|node| node_is_recent(node))
        .or_else(|| managed_node().filter(|node| node.is_file() && node_is_recent(node)))
}

/// Bundled agent that can be installed with one "Install" action in settings (installed via npm). uv (Kimi) and
/// `curl … | bash` (Grok) still have their manual commands run in a terminal as before.
pub fn can_install(kind: &AgentKind) -> bool {
    npm_packages(kind).is_some()
}

/// Whether login can be run in the background without a terminal. **Only CLIs verified on real machines** (2026-10-19, Windows 11):
/// `codex login` finishes automatically via a local listener (localhost:1455), while `claude auth login` accepts the
/// code shown in the browser on stdin (both work without a terminal). Copilot, Qwen and OpenCode logins use an
/// interactive TUI, so they still run in a terminal as before.
pub fn can_login_in_background(kind: &AgentKind) -> bool {
    matches!(kind.id, "claude" | "codex")
}

/// The a b in `install_cmd` (`npm i -g a b`).
fn npm_packages(kind: &AgentKind) -> Option<Vec<&'static str>> {
    let packages: Vec<&'static str> = kind
        .install_cmd
        .strip_prefix("npm i -g ")?
        .split_whitespace()
        .collect();
    (!packages.is_empty()).then_some(packages)
}

/// Install plan: CLIs installed via npm plus ACP adapters preinstalled (version pinned; none if the CLI itself is the adapter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallPlan {
    pub cli_packages: Vec<String>,
    pub adapter: Option<(String, String)>,
}

/// Decide what to install. If the adapter is a different package from the CLI (Claude Code, Codex), install the
/// version used at startup (registry version, or bundled version if unavailable) into mycoder's location and remove it
/// from the CLI's `-g` install (do not download the same hundreds of MB twice).
pub fn install_plan(
    kind: &AgentKind,
    registry: Option<&registry::Registry>,
) -> Option<InstallPlan> {
    let packages = npm_packages(kind)?;
    let separate_adapter = kind.bin != kind.cli_bin;
    let adapter = separate_adapter
        .then(|| {
            readiness::builtin_registry_npm(kind, registry)
                .map(|(name, version)| format!("{name}@{version}"))
                .or_else(|| kind.package.map(str::to_string))
        })
        .flatten();
    let adapter_name = adapter
        .as_deref()
        .map(|spec| registry::split_npm_spec(spec).0.to_string());
    let cli_packages = packages
        .into_iter()
        .filter(|package| adapter_name.as_deref() != Some(registry::split_npm_spec(package).0))
        .map(str::to_string)
        .collect();
    Some(InstallPlan {
        cli_packages,
        adapter: adapter.map(|spec| (spec, kind.bin.to_string())),
    })
}

/// Install the agent (**blocking, network**. Call from the background). `stage` is called whenever the stage changes.
pub fn install_agent(
    kind: &AgentKind,
    registry: Option<&registry::Registry>,
    stage: &dyn Fn(SetupStage),
) -> std::result::Result<(), SetupError> {
    let log_path = log_path();
    let mut log = open_log(log_path.as_deref());
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    write_log(
        &mut log,
        &format!("\n=== Installing {} ({started}) ===", kind.label),
    );
    let result = (|| -> Result<()> {
        let plan = install_plan(kind, registry)
            .with_context(|| format!("{} cannot be installed automatically", kind.label))?;
        stage(SetupStage::Node);
        let node = ensure_node(&mut log)?;
        write_log(&mut log, &format!("node: {}", node.display()));
        if !plan.cli_packages.is_empty() {
            stage(SetupStage::Agent);
            install_globally(&node, &plan.cli_packages, &mut log, log_path.as_deref())?;
        }
        if let Some((package, bin)) = &plan.adapter {
            stage(SetupStage::Adapter);
            write_log(&mut log, &format!("adapter: {package}"));
            install::preinstall(package, bin, &BTreeMap::new())?;
        }
        // Windows: the toolbox is added to PATH at startup, but also reread the registry PATH while we are here.
        host::refresh_search_path();
        Ok(())
    })();
    match result {
        Ok(()) => {
            write_log(&mut log, "done");
            Ok(())
        }
        Err(error) => {
            let message = format!("{error:#}");
            write_log(&mut log, &format!("failed: {message}"));
            drop(log);
            Err(SetupError {
                message,
                log_tail: log_path.as_deref().map(read_tail).unwrap_or_default(),
            })
        }
    }
}

/// Return a usable node (or download it into mycoder's toolbox first).
fn ensure_node(log: &mut Option<std::fs::File>) -> Result<PathBuf> {
    if let Some(node) = usable_node() {
        return Ok(node);
    }
    write_log(log, &format!("downloading Node.js {NODE_VERSION}"));
    download_node()?;
    let node = managed_node().context("cannot determine the toolbox location")?;
    anyhow::ensure!(
        node.is_file(),
        "unpacked Node.js but {} is missing",
        node.display()
    );
    Ok(node)
}

/// Download the official distribution, verify its SHA-256, then place it in the toolbox's `node/` (replacing any previous one).
fn download_node() -> Result<()> {
    let archive = node_archive().with_context(|| {
        format!(
            "mycoder has no Node.js for this platform ({}-{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let toolchain = paths::toolchain_dir().context("cannot determine the toolbox location")?;
    std::fs::create_dir_all(&toolchain)
        .with_context(|| format!("cannot create {}", toolchain.display()))?;
    let work = tempfile::Builder::new()
        .prefix("node-")
        .tempdir_in(&toolchain)
        .context("cannot create a working folder")?;
    let file = work.path().join(&archive.file);
    let url = archive.url();
    deploy::download_with_curl(&url, &file).map_err(anyhow::Error::msg)?;
    let actual = deploy::sha256_file(&file).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        actual == archive.sha256,
        "downloaded Node.js SHA-256 mismatch (expected {} / actual {actual}). Discarded it without using it",
        archive.sha256
    );
    let unpacked = work.path().join("unpacked");
    std::fs::create_dir_all(&unpacked).context("cannot create the unpack destination")?;
    deploy::extract(&file, &url, &unpacked, Path::new("node")).map_err(anyhow::Error::msg)?;
    let inner = unpacked.join(&archive.folder);
    anyhow::ensure!(
        inner.is_dir(),
        "Node.js archive does not contain {}",
        archive.folder
    );
    let target = toolchain.join("node");
    if target.exists() {
        std::fs::remove_dir_all(&target)
            .with_context(|| format!("cannot remove previous {}", target.display()))?;
    }
    std::fs::rename(&inner, &target)
        .with_context(|| format!("cannot place into {}", target.display()))?;
    Ok(())
}

/// `npm install -g --prefix <toolbox>/npm <packages>`. Output goes to the log.
fn install_globally(
    node: &Path,
    packages: &[String],
    log: &mut Option<std::fs::File>,
    log_path: Option<&Path>,
) -> Result<()> {
    let npm = install::Npm::find(node).context("npm not found")?;
    let prefix = npm_prefix().context("cannot determine the toolbox location")?;
    std::fs::create_dir_all(&prefix)
        .with_context(|| format!("cannot create {}", prefix.display()))?;
    write_log(log, &format!("npm install -g {}", packages.join(" ")));
    // Make the node used by npm's postinstall and by the installed CLIs the node we are using.
    let search_path = node
        .parent()
        .map(|directory| {
            let current = std::env::var_os("PATH").unwrap_or_default();
            std::env::join_paths(
                std::iter::once(directory.to_path_buf()).chain(std::env::split_paths(&current)),
            )
            .unwrap_or(current)
        })
        .unwrap_or_default();
    let output = |path: Option<&Path>| -> Stdio {
        path.and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        })
        .map(Stdio::from)
        .unwrap_or_else(Stdio::null)
    };
    let mut child = npm
        .command()
        .args(["install", "-g", "--prefix"])
        .arg(&prefix)
        .args(["--no-audit", "--no-fund", "--loglevel=error"])
        .args(packages)
        .env("PATH", search_path)
        .stdin(Stdio::null())
        .stdout(output(log_path))
        .stderr(output(log_path))
        .spawn()
        .context("cannot start npm")?;
    let deadline = std::time::Instant::now() + INSTALL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok(None) => {
                kill_tree(&mut child);
                anyhow::bail!(
                    "npm install did not finish in {} minutes",
                    INSTALL_TIMEOUT.as_secs() / 60
                );
            }
            Err(error) => anyhow::bail!("cannot wait for npm to finish: {error}"),
        }
    };
    anyhow::ensure!(status.success(), "npm install failed ({status})");
    Ok(())
}

fn log_path() -> Option<PathBuf> {
    Some(paths::logs_dir()?.join("agent-setup.log"))
}

fn open_log(path: Option<&Path>) -> Option<std::fs::File> {
    let path = path?;
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            eprintln!("cannot create the setup log location: {error}");
            return None;
        }
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        Ok(file) => Some(file),
        Err(error) => {
            eprintln!("cannot open the setup log: {error}");
            None
        }
    }
}

fn write_log(log: &mut Option<std::fs::File>, line: &str) {
    if let Some(file) = log.as_mut() {
        if let Err(error) = writeln!(file, "{line}") {
            eprintln!("cannot write to the setup log: {error}");
        }
    }
}

/// Last few lines of the log (skip blank lines, truncate overly long ones).
fn read_tail(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read(path) else {
        return Vec::new();
    };
    tail_lines(&String::from_utf8_lossy(&text), LOG_TAIL_LINES)
}

fn tail_lines(text: &str, count: usize) -> Vec<String> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.chars().take(200).collect())
        .collect();
    lines[lines.len().saturating_sub(count)..].to_vec()
}

/// Stop the child process (kill is enough on Linux; the agent side adopts its grandchildren).
fn kill_tree(child: &mut Child) {
    if let Err(error) = child.kill() {
        // Also reaches here if it has already ended (taskkill stopped it).
        if error.kind() != std::io::ErrorKind::InvalidInput {
            eprintln!("cannot stop the child process: {error}");
        }
    }
    if let Err(error) = child.wait() {
        eprintln!("cannot wait for the child process to end: {error}");
    }
}

// ── Login ─────────────────────────────────────────────────────────────────────────────────────

/// An in-background CLI login (`claude auth login` / `codex login`, etc.). The CLI opens its own browser and exits 0 when done.
/// Claude Code accepts the code shown in the browser on stdin ([`Self::send_code`]).
/// On Drop, stop it if it has not finished.
pub struct LoginSession {
    child: Child,
    stdin: Option<ChildStdin>,
    output: Arc<Mutex<String>>,
    finished: Option<bool>,
}

/// Start one of those bundled logins in the background (on this machine only).
pub fn start_login(kind: &AgentKind) -> Result<LoginSession> {
    host::refresh_search_path();
    let mut words = kind.login_cmd.split_whitespace();
    let program = words.next().context("login command is empty")?;
    let path = find_in_path(program).with_context(|| format!("{program} not found"))?;
    let mut child = child_process::command(&path)
        .args(words)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start login for {}", kind.label))?;
    let output = Arc::new(Mutex::new(String::new()));
    for stream in [
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let output = output.clone();
        std::thread::spawn(move || collect_output(stream, &output));
    }
    let stdin = child.stdin.take();
    Ok(LoginSession {
        child,
        stdin,
        output,
        finished: None,
    })
}

/// Keep reading the output and accumulating it (the CLI writes UTF-8; replace characters cut mid-sequence).
fn collect_output(mut stream: Box<dyn std::io::Read + Send>, output: &Mutex<String>) {
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                if let Ok(mut text) = output.lock() {
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                }
            }
        }
    }
}

impl LoginSession {
    /// Output so far.
    pub fn output(&self) -> String {
        self.output
            .lock()
            .map(|text| text.clone())
            .unwrap_or_default()
    }

    /// URL to open in the browser (the last one the CLI said "open this if it did not open itself").
    pub fn url(&self) -> Option<String> {
        login_url(&self.output())
    }

    /// Whether it is waiting for a pasted code (Claude Code's "Paste code here").
    pub fn asks_for_code(&self) -> bool {
        asks_for_code(&self.output())
    }

    /// Pass the code shown in the browser.
    pub fn send_code(&mut self, code: &str) -> Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .context("login is not accepting input")?;
        writeln!(stdin, "{}", code.trim()).context("cannot pass the code")?;
        stdin.flush().context("cannot pass the code")?;
        Ok(())
    }

    /// Whether it has finished (`Some(true)` = success, `Some(false)` = failure, `None` = still running).
    pub fn poll(&mut self) -> Option<bool> {
        if self.finished.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => self.finished = Some(status.success()),
                Ok(None) => {}
                Err(error) => {
                    eprintln!("cannot wait for login to finish: {error}");
                    self.finished = Some(false);
                }
            }
        }
        self.finished
    }

    /// Cancel it (stop the whole process tree).
    pub fn cancel(&mut self) {
        if self.finished.is_none() {
            self.stdin = None;
            kill_tree(&mut self.child);
            self.finished = Some(false);
        }
    }

    /// Last few lines of output to show on failure.
    pub fn output_tail(&self) -> Vec<String> {
        tail_lines(&self.output(), LOG_TAIL_LINES)
    }
}

impl Drop for LoginSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The last `https://…` in the output (ending at whitespace, a quote or an angle bracket).
pub(crate) fn login_url(output: &str) -> Option<String> {
    output
        .split(|character: char| {
            character.is_whitespace() || matches!(character, '"' | '\'' | '<' | '>')
        })
        .rfind(|word| word.starts_with("https://"))
        .map(|word| word.trim_end_matches(['.', ',', ')']).to_string())
}

fn asks_for_code(output: &str) -> bool {
    output.to_lowercase().contains("paste code")
}

#[cfg(test)]
mod tests {
    // Ignored test: node_is_downloaded_verified_and_runnable downloads Node.js from the network.
    // Opt-in only: cargo test -p acp_client --lib setup::tests::node_is_downloaded_verified_and_runnable -- --ignored
    use super::*;

    fn kind(id: &str) -> &'static AgentKind {
        AGENTS
            .iter()
            .find(|agent| agent.id == id)
            .expect("present in the bundled list")
    }

    /// Official distribution name and inner folder per platform. `None` for unsupported combinations.
    #[test]
    fn node_archives_follow_the_official_names() {
        let windows = node_archive_for("windows", "x86_64").expect("Windows x64");
        assert_eq!(windows.file, format!("node-v{NODE_VERSION}-win-x64.zip"));
        assert_eq!(windows.folder, format!("node-v{NODE_VERSION}-win-x64"));
        assert_eq!(
            windows.url(),
            format!("https://nodejs.org/dist/v{NODE_VERSION}/node-v{NODE_VERSION}-win-x64.zip")
        );
        let mac = node_archive_for("macos", "aarch64").expect("Apple Silicon");
        assert_eq!(mac.folder, format!("node-v{NODE_VERSION}-darwin-arm64"));
        assert!(node_archive_for("freebsd", "x86_64").is_none());
        for (_, _, sha256) in NODE_ARCHIVES {
            assert_eq!(sha256.len(), 64);
            assert!(sha256.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn node_versions_are_read_by_major() {
        assert_eq!(node_major("v24.22.0\n"), Some(24));
        assert_eq!(node_major("v18.0.0"), Some(18));
        assert_eq!(node_major("garbage"), None);
    }

    /// Install plan: if the adapter is a different package from the CLI, install only the CLI with `-g` and place the adapter separately with a pinned version.
    /// A CLI that is itself an ACP adapter (Copilot) has no adapter. Packages installed via uv / curl are out of scope.
    #[test]
    fn the_install_plan_separates_the_cli_and_the_adapter() {
        let codex = install_plan(kind("codex"), None).expect("installed via npm");
        assert_eq!(codex.cli_packages, vec!["@openai/codex".to_string()]);
        let (adapter, bin) = codex.adapter.expect("separate adapter");
        assert!(
            adapter.starts_with("@agentclientprotocol/codex-acp@"),
            "{adapter}"
        );
        assert_eq!(bin, "codex-acp");
        let claude = install_plan(kind("claude"), None).expect("installed via npm");
        assert_eq!(
            claude.cli_packages,
            vec!["@anthropic-ai/claude-code".to_string()]
        );
        let copilot = install_plan(kind("copilot"), None).expect("installed via npm");
        assert_eq!(copilot.cli_packages, vec!["@github/copilot".to_string()]);
        assert_eq!(copilot.adapter, None);
        assert!(
            install_plan(kind("kimi"), None).is_none(),
            "installed via uv"
        );
        assert!(
            install_plan(kind("grok"), None).is_none(),
            "installed via curl"
        );
        assert!(can_install(kind("claude")));
        assert!(!can_install(kind("kimi")));
    }

    /// Pick the URL from login output and detect whether a code is wanted (shape of real output).
    #[test]
    fn login_output_gives_the_url_and_whether_a_code_is_wanted() {
        let claude = "Opening browser to sign in…\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y\nPaste code here if prompted > ";
        assert_eq!(
            login_url(claude).as_deref(),
            Some("https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y")
        );
        assert!(asks_for_code(claude));
        let codex = "Starting local login server on http://localhost:1455.\nIf your browser did not open, navigate to this URL to authenticate:\n\nhttps://auth.openai.com/oauth/authorize?response_type=code&state=z\n\nOn a remote or headless machine? Use `codex login --device-auth` instead.";
        assert_eq!(
            login_url(codex).as_deref(),
            Some("https://auth.openai.com/oauth/authorize?response_type=code&state=z"),
            "does not pick up http localhost; takes the last https"
        );
        assert!(!asks_for_code(codex));
        assert_eq!(login_url("no url here"), None);
    }

    /// **Uses the network** (does not run by default; `cargo test -p acp_client -- --ignored node_is_downloaded`):
    /// download the official Node.js to a temporary mycoder location, verify SHA-256, unpack it, and check that the
    /// node and its bundled npm start. This is exactly the first stage of Install for someone with no Node.js.
    #[test]
    #[ignore]
    fn node_is_downloaded_verified_and_runnable() {
        let home = tempfile::tempdir().expect("temporary folder");
        std::env::set_var("MYCODER_HOME", home.path());
        download_node().expect("downloads and unpacks");
        let node = managed_node().expect("location is decided");
        assert!(node.starts_with(home.path()), "{}", node.display());
        let version = child_process::command(&node)
            .arg("--version")
            .output()
            .expect("node starts");
        assert_eq!(
            String::from_utf8_lossy(&version.stdout).trim(),
            format!("v{NODE_VERSION}")
        );
        let npm = install::Npm::find(&node).expect("bundled npm is found");
        let npm_version = npm.command().arg("--version").output().expect("npm starts");
        assert!(npm_version.status.success(), "{npm_version:?}");
        std::env::remove_var("MYCODER_HOME");
    }

    #[test]
    fn the_log_tail_skips_blank_lines() {
        assert_eq!(
            tail_lines("a\n\nb\n  \nc\nd\n", 3),
            vec!["b".to_string(), "c".to_string(), "d".to_string()]
        );
        assert_eq!(tail_lines("", 3), Vec::<String>::new());
    }

    /// Start a login in the background, accept a code via stdin and wait for it to finish (a real child process).
    /// The fake CLI prints "Paste code here", reads one line, and exits 0 if it is `ok`.
    #[test]
    fn a_login_session_passes_the_code_and_reports_the_end() {
        let (program, args): (PathBuf, Vec<String>) = (
            PathBuf::from("/bin/sh"),
            vec![
                "-c".to_string(),
                "echo 'visit: https://example.invalid/login'; echo 'Paste code here if prompted > '; read code; [ \"$code\" = ok ]".to_string(),
            ],
        );
        let mut child = child_process::command(&program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("starts");
        let output = Arc::new(Mutex::new(String::new()));
        for stream in [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let output = output.clone();
            std::thread::spawn(move || collect_output(stream, &output));
        }
        let stdin = child.stdin.take();
        let mut session = LoginSession {
            child,
            stdin,
            output,
            finished: None,
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !session.asks_for_code() {
            assert!(std::time::Instant::now() < deadline, "{}", session.output());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            session.url().as_deref(),
            Some("https://example.invalid/login")
        );
        session.send_code("ok").expect("passed");
        let finished = loop {
            if let Some(finished) = session.poll() {
                break finished;
            }
            assert!(std::time::Instant::now() < deadline, "{}", session.output());
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(finished, "{}", session.output());
    }
}
