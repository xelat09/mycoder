//! Agent launch resolution: PATH/caches, npm versions, and ACP session probes.

use super::*;

/// Delete the version of the ACP adapter that the current solution does not use from the mycoder location (`external_agents/npm`)
/// (**blocking**, called in the background at startup). We use the npm version in the registry cache and the built-in
/// Default version. Do not delete versions of running sessions ([`install::VersionLease`]). registry cache
/// If I can't read it, I don't do anything (because I don't know which version is current).
pub fn sweep_stale_adapters() {
    let Some(registry) = registry::load_cached() else {
        return;
    };
    let keep: Vec<String> = registry
        .agents
        .iter()
        // Also leave the npm version of the item that also lists binary (embedding will happen in that one, `RegistryAgent::npm`).
        .filter_map(|entry| entry.npm().map(|npx| npx.package.clone()))
        .chain(
            AGENTS
                .iter()
                .filter_map(|agent| agent.package.map(str::to_string)),
        )
        .collect();
    install::sweep_stale_versions(&keep);
}

impl AgentKind {
    /// Set the distribution's env on a resolved command, then overlay the settings' env (settings win).
    fn with_env(
        mut command: AgentCommand,
        base_env: &BTreeMap<String, String>,
        settings_env: BTreeMap<String, String>,
    ) -> AgentCommand {
        command.env = base_env.clone();
        command.env.extend(settings_env);
        command
    }

    /// Decide the startup command in the order of **Settings → Registry → Built-in Catalog** (favorite entrance).
    ///
    /// - `settings`: `agent_servers.<id>` of `settings.json`. If there is `command` **confirm there**
    ///   (No version resolution or registry reference = an escape route where the user has complete control).
    /// - `registry`: Public registry cache. If so, this will be correct for the npm package version.
    ///   Thanks to this path, the version can proceed without waiting for the release of mycoder.
    /// - If neither is present, [`Self::command`] (built-in catalog = default value verified by mycoder).
    ///
    /// `env` **adds the setting to the end of any route** (I don't want to replace the command, but I want to change the environment,
    /// so that it can be represented by `type: "registry"`).
    pub fn resolve_command(
        &self,
        cwd: impl Into<PathBuf>,
        settings: Option<&AgentOverride>,
        registry: Option<&registry::Registry>,
    ) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let settings_env = settings.map(|s| s.env.clone()).unwrap_or_default();

        // 1) Replace the entire command in the settings. PATH Accepts both the above name and absolute path.
        if let Some(override_settings) = settings {
            if let Some(command) = &override_settings.command {
                let path = find_in_path(command).unwrap_or_else(|| PathBuf::from(command));
                let mut args = override_settings.args.clone();
                args.extend(self.extra_args.iter().map(|arg| (*arg).to_string()));
                let mut resolved = AgentCommand::new(path, args, cwd);
                resolved.env = settings_env;
                return Some(resolved);
            }
        }

        // 2) Registry. For embedding, take only the npm version from here (binary / uvx deployment was added in the settings)
        // Default startup of agent only/built-in = PATH / npx is not changed). If there is no npm distribution, proceed to the next step.
        // Get the npm version even for items that also list binary — `launch()` selects binary first, so
        // If judged, claude-acp (which has both) will remain reverted to the built-in default version.
        if let Some(entry) = self
            .registry_id
            .and_then(|id| registry.and_then(|reg| reg.agent(id)))
        {
            if let Some(npx) = entry.npm() {
                if npx.args.is_empty() {
                    if let Some(resolved) = install::cached_command(
                        &npx.package,
                        self.bin,
                        self.extra_args.iter().map(|arg| arg.to_string()).collect(),
                        cwd.clone(),
                    ) {
                        return Some(Self::with_env(resolved, &npx.env, settings_env));
                    }
                }
                // If the same version is in the npx cache, wake it directly (`npm exec` does not have a parent process).
                // If a registry startup argument is included, leave it to npx's interpretation (don't mix it up).
                let cached = npm_npx_cache_root()
                    .filter(|_| npx.args.is_empty())
                    .and_then(|cache| npx_cached_agent(&cache, &npx.package, self.bin));
                if let Some(bin) = cached {
                    let args = self
                        .extra_args
                        .iter()
                        .map(|arg| (*arg).to_string())
                        .collect();
                    return Some(Self::with_env(
                        AgentCommand::new(bin, args, cwd),
                        &npx.env,
                        settings_env,
                    ));
                }
                if let Some(npx_path) = find_in_path("npx") {
                    let mut args = vec!["-y".to_string(), bounded_npm_spec(&npx.package)];
                    args.extend(npx.args.iter().cloned());
                    args.extend(self.extra_args.iter().map(|arg| (*arg).to_string()));
                    let mut resolved = AgentCommand::new(npx_path, args, cwd);
                    resolved.env = npx.env.clone();
                    resolved.env.extend(settings_env);
                    if npx.args.is_empty() {
                        resolved.managed_npm = Some((npx.package.clone(), self.bin.to_string()));
                    }
                    return Some(resolved);
                }
            }
        }

        // 3) Built-in catalog (when the registry cannot be retrieved, offline, or unregistered).
        let mut resolved = self.command(cwd)?;
        resolved.env.extend(settings_env);
        Some(resolved)
    }

    /// Resolve the startup command for this agent (embedded catalog only).
    /// Search order: PATH → managed deployment of mycoder → existing npm cache → npx fallback with reserved managed deployment.
    ///
    /// Use [`Self::resolve_command`] to view settings and registry.
    pub fn command(&self, cwd: impl Into<PathBuf>) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let extra: Vec<String> = self.extra_args.iter().map(|arg| arg.to_string()).collect();
        // 1) Single binary of PATH
        if let Some(path) = find_in_path(self.bin) {
            return Some(AgentCommand::new(path, extra, cwd));
        }
        if let Some(command) = self.package.and_then(|package| {
            install::cached_command(package, self.bin, extra.clone(), cwd.clone())
        }) {
            return Some(command);
        }
        // 2) Zed-deployed npx cache (no net required)
        if let Some(bin) = zed_cached_agent(self.bin) {
            return Some(AgentCommand::new(bin, extra, cwd));
        }
        // 3) npx fallback (only agents with npm packages; node/npx required for PATH).
        // If the same version is in the npx cache, wake it directly.
        let package = self.package?;
        if let Some(bin) =
            npm_npx_cache_root().and_then(|cache| npx_cached_agent(&cache, package, self.bin))
        {
            return Some(AgentCommand::new(bin, extra, cwd));
        }
        let npx = find_in_path("npx")?;
        let mut args = vec!["-y".to_string(), bounded_npm_spec(package)];
        args.extend(extra);
        let mut command = AgentCommand::new(npx, args, cwd);
        command.managed_npm = Some((package.to_string(), self.bin.to_string()));
        Some(command)
    }

    /// Local installation status (for status display on the settings screen). I don't even look at the authentication status (=I leave it to CLI).
    pub fn availability(&self) -> Availability {
        if find_in_path(self.bin).is_some() || zed_cached_agent(self.bin).is_some() {
            Availability::Installed
        } else if self.package.is_some() && find_in_path("npx").is_some() {
            Availability::Npx // There is no bin, but you can get it for the first time with npx
        } else {
            Availability::Missing // No bin, outside npm (manual installation required. Example: Kimi=uv)
        }
    }

    /// vendor CLI Is the body located in PATH? Do not confuse this with the installation status of ACP adapter.
    pub fn cli_installed(&self) -> bool {
        find_in_path(self.cli_bin).is_some()
    }

    /// vendor CLI Name of main body (name to search for with PATH). The fact that the AI ​​agent page in the settings read in the background
    /// Match with ([`readiness::HostFacts`]) (don't walk on PATH while drawing).
    pub fn cli_command(&self) -> &'static str {
        self.cli_bin
    }
}

impl AgentKind {
    /// Resolves only existing ACP adapter without causing net acquisition.
    pub(crate) fn installed_command(&self, cwd: impl Into<PathBuf>) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let path = find_in_path(self.bin).or_else(|| zed_cached_agent(self.bin))?;
        Some(AgentCommand::new(
            path,
            self.extra_args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect(),
            cwd,
        ))
    }

    /// Execute initialize → session/new for a short time. No prompts are sent, so there is no usage fee.
    /// Drop of [`host::HostProcess`] kills/wait the child on either timeout or completion.
    pub(crate) async fn probe_acp_session(&self, cwd: impl Into<PathBuf>) -> bool {
        let Some(command) = self.installed_command(cwd) else {
            return false;
        };
        probe_session(&command, Duration::from_secs(4)).await
    }

    /// Resolve in the order of **Settings → Registry → Built-in** on the specified host (remote compatible version).
    ///
    /// On remote, the settings `command` and the npm package version of the registry are effective, and the search itself is
    /// Do this on the remote side (the principle of using remote authentication information only on the remote side remains unchanged).
    ///
    /// Do not mix the three states of the return value: `Ok(Some)` = Found / `Ok(None)` = **Searched but not found** (Go to introduction guide)/
    /// `Err` = **Couldn't find** (SSH reconnection failure, etc. Issue the cause statement as is). Previously also `Err`
    /// Because it was folded into `None`, SSH was cut off and it said "claude-agent-acp cannot be found."
    /// There was a false alarm (2026-09-08 actual machine).
    pub fn resolve_command_on(
        &self,
        host: &dyn Host,
        cwd: impl Into<PathBuf>,
        settings: Option<&AgentOverride>,
        registry: Option<&registry::Registry>,
    ) -> Result<Option<AgentCommand>> {
        let _ = host;
        Ok(self.resolve_command(cwd.into(), settings, registry))
    }

    /// Resolve agent on the specified host. The three states of the return value are the same as [`Self::resolve_command_on`].
    pub fn command_on(
        &self,
        host: &dyn Host,
        cwd: impl Into<PathBuf>,
    ) -> Result<Option<AgentCommand>> {
        let _ = host;
        Ok(self.command(cwd.into()))
    }
}

/// Change npm specification from exact match pin to upper bound range (`pkg@1.2.3` → `pkg@0.0.0 - 1.2.3`).
///
/// If you fix it to an exact match, in an environment where npm's `min-release-age` is set, the version immediately after publication will be
/// Doesn't fit** (the version is rejected as ``too new'', and no alternative versions are specified).
/// Just by deciding the upper limit, npm can choose the latest version that meets the conditions.
///
/// **hyphen notation** instead of `<=1.2.3` is because of Windows — `npm.cmd` via PowerShell
/// When started, `<` is eaten as an input redirect.
///
/// Do not touch the specification that does not include the version (`opencode-ai` = always the latest) and the beginning `@` of the scoped package name.
pub(crate) fn bounded_npm_spec(package: &str) -> String {
    // The first `@` is a scope, not a version separator (`@scope/name@1.2.3`).
    let Some(separator) = package.rfind('@').filter(|index| *index > 0) else {
        return package.to_string();
    };
    let (name, version) = package.split_at(separator);
    let version = &version[1..];
    //Do not touch if version is empty or already specified range/tag (do not add upper limit twice).
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return package.to_string();
    }
    format!("{name}@0.0.0 - {version}")
}

pub(crate) async fn probe_session(command: &AgentCommand, timeout: Duration) -> bool {
    let mut spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        .envs(command.env.clone());
    // Check in the same way as when starting (do not use a specification that points to a file that does not exist). Notification is only made at startup.
    ignore_missing_claude_executable(LocalHost::shared().as_ref(), command, &mut spec);
    let mut process = match LocalHost::shared().spawn_process(&spec) {
        Ok(process) => process,
        Err(_) => return false,
    };
    let stdin = match process.take_stdin() {
        Ok(stdin) => stdin,
        Err(_) => return false,
    };
    let stdout = match process.take_stdout() {
        Ok(stdout) => stdout,
        Err(_) => return false,
    };
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );
    let cwd = command.cwd.clone();
    let probe = FutureExt::fuse(acp::Client.v1().connect_with(
        transport,
        async move |connection| {
            connection
                .send_request(initialize_request())
                .block_task()
                .await?;
            connection
                .send_request(v1::NewSessionRequest::new(&cwd))
                .block_task()
                .await?;
            Ok::<(), acp::Error>(())
        },
    ));
    let deadline = FutureExt::fuse(async_io::Timer::after(timeout));
    futures::pin_mut!(probe, deadline);
    futures::select! {
        result = probe => result.is_ok(),
        _ = deadline => false,
    }
}

/// Candidate npx cache location for Zed (`<root>/node/cache/_npx`).
///
/// **This is Zed's own directory convention**, so mycoder's `paths` crate is not used (it is a place for another app).
/// Since it varies depending on the version and platform, try the existing ones in order. Always put mac's traditional path at the beginning
/// = On Mac, the result will be the same as before (WINDOWS-PORT.md §D8).
/// Location of npm's npx cache (`~/.npm/_npx`). If you have `npm_config_cache`, that's it.
pub(crate) fn npm_npx_cache_root() -> Option<PathBuf> {
    if let Some(cache) = std::env::var_os("npm_config_cache") {
        return Some(PathBuf::from(cache).join("_npx"));
    }
    Some(paths::home_dir()?.join(".npm/_npx"))
}

/// Adapter executable file that `npx -y <package>@<version>` is **already included**.
///
/// If you wake it up via `npx`, the `npm exec` process continues to live as the parent of the agent (actually 48 MB/book.
/// Dependency resolution takes around 1 second each time it starts). If the same thing is in the cache, you can wake it up directly and you don't need both.
///
/// Used only when **exactly the same version as the specified version** is included. If you set it to "anything below the upper limit",
/// Even if the registry is updated, it will continue to use the old cache and will not be updated (if not, it will continue to use npx as before)
/// Leave it to = npx will install a new version and use it directly from next boot).
pub(crate) fn npx_cached_agent(cache_root: &Path, package: &str, bin: &str) -> Option<PathBuf> {
    // The first `@` is scope. The version separator is the last `@`.
    let separator = package.rfind('@').filter(|index| *index > 0)?;
    let (name, version) = (&package[..separator], &package[separator + 1..]);
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None; // "Which version" of range and tag specification is not determined
    }
    for entry in std::fs::read_dir(cache_root).ok()?.flatten() {
        let modules = entry.path().join("node_modules");
        let manifest = modules.join(name).join("package.json");
        let installed = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|json| json.get("version")?.as_str().map(str::to_string));
        let candidate = modules.join(".bin").join(bin);
        if installed.as_deref() == Some(version) && candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn zed_npx_cache_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = paths::home_dir() {
        roots.push(home.join("Library/Application Support/Zed")); // macOS (legacy)
        roots.push(home.join(".local/share/zed")); // Linux
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Zed")); // Windows
    }
    roots
        .into_iter()
        .map(|root| root.join("node/cache/_npx"))
        .collect()
}

/// Find the specified `.bin/<name>` in Zed's npx cache. Since it is a node shebang, node is required for PATH.
/// `<cache>/<hash>/node_modules/.bin/<name>`。
pub(crate) fn zed_cached_agent(bin: &str) -> Option<PathBuf> {
    for cache in zed_npx_cache_roots() {
        let Ok(entries) = std::fs::read_dir(&cache) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path().join("node_modules/.bin").join(bin);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Find binary from PATH.
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    // Resolution rules are consolidated into host. **Windows cannot be found unless the extension is included**
    // (`claude` in ACP is `claude.cmd` on Windows), so don't join here naively.
    host::find_in_path(binary)
}
