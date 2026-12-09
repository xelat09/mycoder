//! Separate installation and startup of local npm adapter. Node is borrowed from PATH (if it is not available, "Install" in the settings is
//! Add to mycoder's toolbox/`setup`). Publish only the completed version directory and do not rewrite the currently running version.
//!
//! Windows uses the same route (until 2026-10-19 Windows relies on npx, the first thread resolves npx every time)
//! I was waiting). npm directly launches `npm-cli.js` included with Node.js in node ([`Npm`]).
use super::*;
use std::ffi::OsString;

fn directory(root: &Path, package: &str) -> PathBuf {
    // '%' is not included in the allowed package names, so scope-separated substitutions do not conflict.
    root.join(package.replace('/', "%2F"))
}

/// The form that starts npm (the program and the arguments you prepend to it).
///
/// Windows **starts `npm-cli.js` included with Node.js directly in node**. If you go through `npm.cmd`,
/// There are many accidents with cmd argument interpretation (`<` `>` `^` `&`) and PowerShell execution policy (`npm.ps1`).
/// For mac / Linux, the PATH is `npm` (or node + `npm-cli.js` if there is none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Npm {
    program: PathBuf,
    leading: Vec<OsString>,
}

impl Npm {
    /// Look for npm next to `node`.
    pub(crate) fn find(node: &Path) -> Option<Self> {
        let beside = || {
            npm_cli_beside(node).map(|script| Self {
                program: node.to_path_buf(),
                leading: vec![script.into_os_string()],
            })
        };
        let on_path = || {
            find_in_path("npm").map(|program| Self {
                program,
                leading: Vec::new(),
            })
        };
        on_path().or_else(beside)
    }

    /// `Command` with the first argument added (does not display console window).
    pub(crate) fn command(&self) -> std::process::Command {
        let mut command = child_process::command(&self.program);
        command.args(&self.leading);
        command
    }

    #[cfg(all(test, unix))]
    fn program(program: &Path) -> Self {
        Self {
            program: program.to_path_buf(),
            leading: Vec::new(),
        }
    }
}

/// `npm-cli.js` next to `node` in the Node.js distribution (`<dir>\node_modules\npm`/
/// `<dir>/../lib/node_modules/npm` for mac / Linux). Follow the symlink (Homebrew/nvm) and search.
fn npm_cli_beside(node: &Path) -> Option<PathBuf> {
    let node = paths::canonicalize(node).unwrap_or_else(|_| node.to_path_buf());
    let directory = node.parent()?;
    let mut candidates = vec![directory.join("node_modules/npm/bin/npm-cli.js")];
    if let Some(parent) = directory.parent() {
        candidates.push(parent.join("lib/node_modules/npm/bin/npm-cli.js"));
    }
    candidates.into_iter().find(|candidate| candidate.is_file())
}

/// Install and clean one file at a time (even if multiple threads start for the first time in the same app, npm install will only be performed once).
/// Cleaning does not erase the version just introduced).
static INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn install_guard() -> Result<std::sync::MutexGuard<'static, ()>> {
    INSTALL
        .lock()
        .map_err(|_| anyhow::anyhow!("Introduction lock is broken"))
}

/// Put the adapter (if it doesn't already exist) in the mycoder location ("Install" in the settings
/// Call first to avoid waiting). `package` is a fixed name (`@scope/name@1.2.3`) up to the version.
pub(crate) fn preinstall(
    package: &str,
    bin: &str,
    environment: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    preinstall_leased(package, bin, environment).map(|(entry, _lease)| entry)
}

/// [`preinstall`] and also removes the ``in use'' mark ([`VersionLease`]) for that version (it will not be cleared by cleaning immediately after installation).
fn preinstall_leased(
    package: &str,
    bin: &str,
    environment: &BTreeMap<String, String>,
) -> Result<(PathBuf, VersionLease)> {
    let root = paths::external_agents_dir()
        .context("There is no place to introduce it")?
        .join("npm");
    anyhow::ensure!(
        exact_package(package).is_some(),
        "\u{7248}\u{304c}\u{56fa}\u{5b9a}\u{3055}\u{308c}\u{3066}\u{3044}\u{306a}\u{3044}: {package}"
    );
    let directory = directory(&root, package);
    let _guard = install_guard()?;
    if installed_entry(&directory, package, bin).is_none() {
        let node = find_in_path("node").context("Node is missing")?;
        let npm = Npm::find(&node).context("No npm")?;
        install_package(&root, &directory, package, bin, &npm, environment)?;
    }
    let lease = VersionLease::take(&directory).context("This version is being deleted")?;
    let entry = installed_entry(&directory, package, bin).context("No implementation results")?;
    Ok((entry, lease))
}

/// Mark the version directory as "in use". While [`AgentCommand`] who has this is alive (= with that command
/// While the spawning process is running), cleaning old versions does not erase them.
///
/// The  mark indicates a **shared lock** (OS file lock/another mycoder lock) to `<version directory name>.lock` in the storage area.
/// Also works for processes (if it crashes, the OS will remove it). Cleaning erases only the version for which the **exclusive lock** has been removed. do not place in the plate
/// because Windows does not allow you to move directories that contain open files.
///
/// The adapter uses its own version of the file even after startup. codex-acp uses `initialize` to display the Codex itself, even during conversation.
/// Start the included `rg` etc. from the version directory. When codex-acp was upgraded to 2.5.0 on 2026-11-02,
/// The installation cleanup erased the previous version while it was still starting, causing the Codex thread to "quit immediately after starting."
#[derive(Debug)]
pub(crate) struct VersionLease {
    /// `None` = Locks cannot be taken with this file system (use without markings, cleaning or deleting).
    _lock: Option<std::fs::File>,
}

impl VersionLease {
    /// Mark the version of `directory`. `None` if cleaning is being erased (exclusively locked).
    fn take(directory: &Path) -> Option<Self> {
        let file = match open_lock(directory) {
            Ok(file) => file,
            Err(error) => {
                eprintln!(
                    "ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{4f7f}\u{7528}\u{4e2d}\u{306e}\u{5370}\u{3092}\u{4f5c}\u{308c}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                    directory.display()
                );
                return Some(Self { _lock: None });
            }
        };
        match file.try_lock_shared() {
            Ok(()) => Some(Self { _lock: Some(file) }),
            Err(std::fs::TryLockError::WouldBlock) => None,
            Err(std::fs::TryLockError::Error(error)) => {
                eprintln!(
                    "ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{4f7f}\u{7528}\u{4e2d}\u{306e}\u{5370}\u{3092}\u{4ed8}\u{3051}\u{3089}\u{308c}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                    directory.display()
                );
                Some(Self { _lock: None })
            }
        }
    }
}

/// File marked as "in use" for version (`<location>/<version directory name>.lock`).
fn lock_path(directory: &Path) -> PathBuf {
    let mut name = directory.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    directory.with_file_name(name)
}

fn open_lock(directory: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path(directory))
}

pub(super) fn cached_command(
    package: &str,
    bin: &str,
    args: Vec<String>,
    cwd: PathBuf,
) -> Option<AgentCommand> {
    let root = paths::external_agents_dir()?.join("npm");
    let node = find_in_path("node")?;
    let directory = directory(&root, package);
    installed_entry(&directory, package, bin)?;
    // Check it again after marking it (if the cleaning is finished before you put it on, don't use it).
    let lease = VersionLease::take(&directory)?;
    let entry = installed_entry(&directory, package, bin)?;
    let mut direct_args = vec![entry.to_string_lossy().into_owned()];
    direct_args.extend(args);
    let mut command = AgentCommand::new(node, direct_args, cwd);
    command.lease = Some(lease);
    Some(command)
}

pub(super) fn prepare(mut command: AgentCommand) -> AgentCommand {
    let Some((package, bin)) = command.managed_npm.take() else {
        return command;
    };
    // The non-fixed version uses the traditional boot path (npx).
    if exact_package(&package).is_none() {
        return command;
    }
    // Even if multiple threads start for the first time in the same app, npm install will only be executed once (preinstall lock).
    let prepared = (|| -> Result<(PathBuf, PathBuf, VersionLease)> {
        let node = find_in_path("node").context("Node is missing")?;
        let (entry, lease) = preinstall_leased(&package, &bin, &command.env)?;
        Ok((node, entry, lease))
    })();
    match prepared {
        Ok((node, entry, lease)) => {
            // Keep only the agent's own arguments, excluding the original -y and npm spec.
            let extra = command.args.split_off(2);
            command.path = node;
            command.args = vec![entry.to_string_lossy().into_owned()];
            command.args.extend(extra);
            command.lease = Some(lease);
        }
        Err(error) => eprintln!("ACP adapter management deployment failed, booting npx: {error:#}"),
    }
    command
}

fn install_package(
    root: &Path,
    directory: &Path,
    package: &str,
    bin: &str,
    npm: &Npm,
    environment: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let staging = tempfile::Builder::new()
        .prefix("install-")
        .tempdir_in(root)?;
    std::fs::write(staging.path().join("package.json"), r#"{"private":true}"#)?;
    let mut child = npm
        .command()
        .args([
            "install",
            "--global=false",
            "--save-exact",
            "--no-audit",
            "--no-fund",
        ])
        .arg("--prefix")
        .arg(staging.path())
        .args(["--", package])
        .current_dir(staging.path())
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            outcome => {
                let _killed = child.kill();
                let _waited = child.wait();
                anyhow::bail!("npm install does not complete: {outcome:?}");
            }
        }
    };
    anyhow::ensure!(status.success(), "npm install: {status}");
    anyhow::ensure!(
        installed_entry(staging.path(), package, bin).is_some(),
        "\u{5c0e}\u{5165}\u{3057}\u{305f}\u{5b9f}\u{884c}\u{30d5}\u{30a1}\u{30a4}\u{30eb}\u{3092}\u{691c}\u{8a3c}\u{3067}\u{304d}\u{306a}\u{3044}"
    );
    if let Err(error) = std::fs::rename(staging.path(), directory) {
        // Use the finished product only if another mycoder process published the same version first.
        anyhow::ensure!(
            installed_entry(directory, package, bin).is_some(),
            "\u{5c0e}\u{5165}\u{5148}\u{3092}\u{78ba}\u{5b9a}\u{3067}\u{304d}\u{306a}\u{3044}: {error}"
        );
    }
    let entry = installed_entry(directory, package, bin).context("No implementation results")?;
    remove_stale_versions(root, package, directory);
    Ok(entry)
}

/// Delete **older versions** of the same package. One version of the adapter is 260 MB, and each time the registry is updated,
/// In order to accumulate, the previous version is folded as soon as the new version can be published.
///
/// **Do not delete the version in use (someone owns [`VersionLease`])**. The adapter keeps its own version of the file even after startup.
/// Since it is used, if you delete the version of a running session, it will crash if it is in the middle of startup, and the tool will break if it is in the middle of a conversation. The remaining version is
/// Delete the next installation or startup cleanup ([`sweep_stale_versions`]) after it is no longer used.
fn remove_stale_versions(root: &Path, package: &str, keep: &Path) {
    let Some((name, _)) = exact_package(package) else {
        return;
    };
    let prefix = format!("{}@", name.replace('/', "%2F"));
    for stale in version_directories(root) {
        let matches_package = stale
            .file_name()
            .is_some_and(|file_name| file_name.to_string_lossy().starts_with(&prefix));
        if stale != keep && matches_package {
            remove_version(&stale);
        }
    }
    remove_leftovers(root);
}

/// Cleaning the storage area (call in the background at startup/**blocking**). `keep` (package name fixed to version used by current solution)
/// Delete the version that is not in use if it is not in use. The version left behind because it was in use during the cleanup after installation, and the traces of deletions that stopped midway.
/// I'll settle this here. Turn in the same lock as the installation (do not erase the version just installed in the old list).
pub(crate) fn sweep_stale_versions(keep: &[String]) {
    let Some(root) = paths::external_agents_dir().map(|dir| dir.join("npm")) else {
        return;
    };
    let _guard = match install_guard() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("Unable to clean ACP adapter storage: {error:#}");
            return;
        }
    };
    sweep_stale_versions_in(&root, keep);
}

fn sweep_stale_versions_in(root: &Path, keep: &[String]) {
    let keep: std::collections::HashSet<PathBuf> = keep
        .iter()
        .filter(|package| exact_package(package).is_some())
        .map(|package| directory(root, package))
        .collect();
    for version in version_directories(root) {
        if !keep.contains(&version) {
            remove_version(&version);
        }
    }
    remove_leftovers(root);
}

/// Version directories in the storage area (only directories in the form `<name>@<version>`. `install-*` in the middle of installation and
/// Do not include files marked `.removing-*`).
fn version_directories(root: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Unable to read ACP adapter location: {error}");
            }
            return Vec::new();
        }
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy().replace("%2F", "/");
                exact_package(&name).is_some()
            })
        })
        .collect()
}

/// Delete one unused version. If it is in use (someone has the mark) or you cannot check the mark, leave it alone `false`.
///
/// Move the version aside (`.removing-*`) and delete it while holding the exclusive lock. The person who tried to wake up after being dismissed will be marked with a mark.
/// Check the version after adding it, so don't use the missing version ([`VersionLease`]).
fn remove_version(directory: &Path) -> bool {
    let lock = match open_lock(directory) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!(
                "\u{53e4}\u{3044} ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{4f7f}\u{7528}\u{4e2d}\u{306e}\u{5370}\u{3092}\u{78ba}\u{304b}\u{3081}\u{3089}\u{308c}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                directory.display()
            );
            return false;
        }
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return false,
        Err(std::fs::TryLockError::Error(error)) => {
            eprintln!(
                "\u{53e4}\u{3044} ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{4f7f}\u{7528}\u{4e2d}\u{306e}\u{5370}\u{3092}\u{78ba}\u{304b}\u{3081}\u{3089}\u{308c}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                directory.display()
            );
            return false;
        }
    }
    let name = directory
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let removing = directory.with_file_name(format!(".removing-{}-{name}", std::process::id()));
    if let Err(error) = std::fs::rename(directory, &removing) {
        eprintln!(
            "\u{53e4}\u{3044} ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{3092}\u{9000}\u{3051}\u{3089}\u{308c}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
            directory.display()
        );
        return false;
    }
    drop(lock);
    remove_lock_file(&lock_path(directory));
    if let Err(error) = std::fs::remove_dir_all(&removing) {
        // The next cleaning ([`remove_leftovers`]) will erase the removed traces. It's a name that won't wake anyone up, so there's no harm in it.
        eprintln!(
            "\u{53e4}\u{3044} ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{3092}\u{6d88}\u{305b}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
            removing.display()
        );
    }
    true
}

/// Erase the trace of deletion that stopped midway (`.removing-*`) and the file marked with no version.
fn remove_leftovers(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".removing-") {
            if let Err(error) = std::fs::remove_dir_all(&path) {
                eprintln!(
                    "ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{524a}\u{9664}\u{306e}\u{8de1}\u{3092}\u{6d88}\u{305b}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                    path.display()
                );
            }
        } else if let Some(version) = name.strip_suffix(".lock") {
            if root.join(version).exists() {
                continue;
            }
            // Even if there is no plate, if someone is currently holding it (while checking the plate), do not touch it.
            let Ok(lock) = std::fs::OpenOptions::new().write(true).open(&path) else {
                continue;
            };
            if lock.try_lock().is_ok() {
                drop(lock);
                remove_lock_file(&path);
            }
        }
    }
}

fn remove_lock_file(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            eprintln!(
                "ACP \u{30a2}\u{30c0}\u{30d7}\u{30bf}\u{306e}\u{4f7f}\u{7528}\u{4e2d}\u{306e}\u{5370}\u{3092}\u{6d88}\u{305b}\u{306a}\u{3044}\u{ff08}{}\u{ff09}: {error}",
                path.display()
            );
        }
    }
}

/// The version of `name` (read only/setting AI agent
/// Used by the page for the "current version"). Only the completed version (the one whose package.json name and version match the storage name).
pub(super) fn installed_versions(name: &str) -> Vec<String> {
    let Some(root) = paths::external_agents_dir().map(|dir| dir.join("npm")) else {
        return Vec::new();
    };
    installed_versions_in(&root, name)
}

/// The body of [`installed_versions`] (you can pass the location).
fn installed_versions_in(root: &Path, name: &str) -> Vec<String> {
    let prefix = format!("{}@", name.replace('/', "%2F"));
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let directory = entry.file_name().to_string_lossy().into_owned();
            let version = directory.strip_prefix(&prefix)?;
            let manifest = entry
                .path()
                .join("node_modules")
                .join(name)
                .join("package.json");
            let manifest: serde_json::Value =
                serde_json::from_reader(std::fs::File::open(manifest).ok()?).ok()?;
            (manifest.get("name")?.as_str()? == name
                && manifest.get("version")?.as_str()? == version)
                .then(|| version.to_string())
        })
        .collect()
}

fn exact_package(package: &str) -> Option<(&str, &str)> {
    let (name, version) = package.rsplit_once('@')?;
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    };
    let valid_name = if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('/')
            .is_some_and(|(scope, name)| valid_part(scope) && valid_part(name))
    } else {
        valid_part(name)
    };
    let components: Vec<_> = version.split('.').collect();
    (valid_name
        && components.len() == 3
        && components
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())))
    .then_some((name, version))
}

fn installed_entry(directory: &Path, package: &str, bin: &str) -> Option<PathBuf> {
    let (name, version) = exact_package(package)?;
    let package_dir = directory.join("node_modules").join(name);
    let manifest: serde_json::Value =
        serde_json::from_reader(std::fs::File::open(package_dir.join("package.json")).ok()?)
            .ok()?;
    if manifest.get("name")?.as_str()? != name || manifest.get("version")?.as_str()? != version {
        return None;
    }
    let bins = manifest.get("bin")?;
    let relative = bins.as_str().or_else(|| bins.get(bin)?.as_str())?;
    // paths::canonicalize removes the Windows verbatim form (`\\?\C:\…`) = the path passed to the node becomes a normal form.
    let entry = paths::canonicalize(package_dir.join(relative)).ok()?;
    if !entry.starts_with(paths::canonicalize(&package_dir).ok()?) {
        return None;
    }
    // Target only JS entries that can be passed to node (do not run native CLI incorrectly).
    matches!(entry.extension()?.to_str()?, "js" | "mjs" | "cjs").then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn install_publishes_only_a_complete_adapter() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let npm = root.path().join("npm");
        std::fs::write(&npm, r##"#!/bin/sh
set -eu
test "$1" = install
test "$2" = --global=false
test "$3" = --save-exact
mkdir -p node_modules/adapter
printf '%s' '{"name":"adapter","version":"1.2.3","bin":{"adapter":"index.js"}}' > node_modules/adapter/package.json
printf '%s' 'console.log("adapter")' > node_modules/adapter/index.js
"##).unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o700)).unwrap();
        let destination = root.path().join("adapter@1.2.3");
        let entry = install_package(
            root.path(),
            &destination,
            "adapter@1.2.3",
            "adapter",
            &Npm::program(&npm),
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(entry.starts_with(destination.canonicalize().unwrap()));
        assert!(entry.is_file());
        // Do not publish unfinished installations as version directories.
        std::fs::write(&npm, "#!/bin/sh\nexit 1\n").unwrap();
        let failed = root.path().join("adapter@1.2.4");
        assert!(install_package(
            root.path(),
            &failed,
            "adapter@1.2.4",
            "adapter",
            &Npm::program(&npm),
            &BTreeMap::new()
        )
        .is_err());
        assert!(!failed.exists());
        assert!(entry.is_file());
        assert!(std::fs::read_dir(root.path()).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("install-")));
    }

    #[test]
    fn publishing_a_version_removes_the_older_ones_of_the_same_package() {
        let root = tempfile::tempdir().unwrap();
        let version = |name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.join("node_modules")).unwrap();
            path
        };
        let current = version("@scope%2Fadapter@1.2.4");
        let old = version("@scope%2Fadapter@1.2.3");
        let other_package = version("@scope%2Fother@1.2.3");
        // Match up to the version break (do not confuse `adapter-extra` with an older version of `adapter`).
        let similar_name = version("@scope%2Fadapter-extra@1.2.3");
        remove_stale_versions(root.path(), "@scope/adapter@1.2.4", &current);
        assert!(current.is_dir());
        assert!(!old.exists());
        assert!(other_package.is_dir());
        assert!(similar_name.is_dir());
    }

    /// The version of a running session (the version with the mark) will not be deleted even if a new version is published. It will disappear when you clean it after the mark is removed.
    /// 2026-11-02: Introduction of codex-acp 2.5.0 erased the previous version while it was starting up, and the Codex thread crashed immediately after starting up.
    #[test]
    fn a_version_in_use_survives_until_its_sessions_end() {
        let root = tempfile::tempdir().unwrap();
        let version = |name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.join("node_modules")).unwrap();
            path
        };
        let current = version("@scope%2Fadapter@1.2.4");
        let running = version("@scope%2Fadapter@1.2.3");
        let lease = VersionLease::take(&running).expect("Not in the process of erasing");

        remove_stale_versions(root.path(), "@scope/adapter@1.2.4", &current);
        assert!(running.is_dir(), "Keep the version in use");

        drop(lease);
        // At the moment when another parallel test starts a child process (from fork to exec), the marked file descriptor is also
        // Duplicated and lock remains momentarily. In the actual performance, it only "appears while in use for a little longer" (it falls on the side that does not erase).
        for _ in 0..50 {
            sweep_stale_versions_in(root.path(), &["@scope/adapter@1.2.4".to_string()]);
            if !running.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !running.exists(),
            "The used version disappears by cleaning."
        );
        assert!(current.is_dir());
        assert!(
            !lock_path(&running).exists(),
            "\u{6d88}\u{3057}\u{305f}\u{7248}\u{306e}\u{5370}\u{306e}\u{30d5}\u{30a1}\u{30a4}\u{30eb}\u{3082}\u{6b8b}\u{3055}\u{306a}\u{3044}"
        );
    }

    /// A version that is being erased (exclusively locked) cannot be marked = the creator side is not used.
    #[test]
    fn a_version_being_removed_cannot_be_leased() {
        let root = tempfile::tempdir().unwrap();
        let removing = root.path().join("@scope%2Fadapter@1.2.3");
        std::fs::create_dir_all(&removing).unwrap();
        let exclusive = open_lock(&removing).unwrap();
        exclusive.try_lock().unwrap();
        assert!(VersionLease::take(&removing).is_none());
        drop(exclusive);
        // At the moment when another parallel test wakes up a child process (from fork to exec), the exclusive lock descriptor is also transferred to the child.
        // Duplicated and lock remains momentarily (same as test above). Wait a little while until it comes off.
        let mut leased = VersionLease::take(&removing);
        for _ in 0..50 {
            if leased.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            leased = VersionLease::take(&removing);
        }
        assert!(
            leased.is_some(),
            "Once the lock is released, you can mark it."
        );
    }

    /// Cleaning leaves the version in `keep` and the current version of another package, and cleans up the traces of deletions that stopped along the way and the marks with no version.
    #[test]
    fn sweeping_keeps_current_versions_and_clears_leftovers() {
        let root = tempfile::tempdir().unwrap();
        let version = |name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.join("node_modules")).unwrap();
            path
        };
        let codex = version("@scope%2Fcodex@2.5.0");
        let old_codex = version("@scope%2Fcodex@1.8.0");
        let claude = version("claude@0.99.1");
        let interrupted = version(".removing-1-@scope%2Fcodex@1.0.0");
        let installing = version("install-abc123");
        let orphan_lock = root.path().join("@scope%2Fcodex@0.9.0.lock");
        std::fs::write(&orphan_lock, "").unwrap();

        sweep_stale_versions_in(
            root.path(),
            &[
                "@scope/codex@2.5.0".to_string(),
                "claude@0.99.1".to_string(),
            ],
        );
        assert!(codex.is_dir());
        assert!(claude.is_dir());
        assert!(!old_codex.exists());
        assert!(
            !interrupted.exists(),
            "Erase the traces of stopped deletions"
        );
        assert!(
            !orphan_lock.exists(),
            "Erase the mark that does not have a version"
        );
        assert!(
            installing.is_dir(),
            "\u{5c0e}\u{5165}\u{9014}\u{4e2d}\u{306e}\u{30c7}\u{30a3}\u{30ec}\u{30af}\u{30c8}\u{30ea}\u{306f}\u{6383}\u{9664}\u{306e}\u{5bfe}\u{8c61}\u{306b}\u{3057}\u{306a}\u{3044}\u{ff08}\u{5c0e}\u{5165}\u{306e}\u{5074}\u{304c}\u{7247}\u{4ed8}\u{3051}\u{308b}\u{ff09}"
        );
    }

    /// Read the version in the storage area ("Current version" in settings). Another package with a similar name and the version inside are in the storage location.
    /// Things that don't match the name (such as introductions that stopped midway) are not counted.
    #[test]
    fn installed_versions_are_read_from_completed_installs_only() {
        let root = tempfile::tempdir().unwrap();
        let install = |directory: &str, name: &str, version: &str| {
            let package = root.path().join(directory).join("node_modules").join(name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("package.json"),
                format!(r#"{{"name":"{name}","version":"{version}"}}"#),
            )
            .unwrap();
        };
        install("@scope%2Fadapter@0.81.2", "@scope/adapter", "0.81.2");
        install(
            "@scope%2Fadapter-extra@1.0.0",
            "@scope/adapter-extra",
            "1.0.0",
        );
        install("@scope%2Fadapter@0.84.0", "@scope/adapter", "0.83.0");
        let mut versions = installed_versions_in(root.path(), "@scope/adapter");
        versions.sort();
        assert_eq!(versions, vec!["0.81.2".to_string()]);
        assert!(installed_versions_in(&root.path().join("missing"), "@scope/adapter").is_empty());
    }

    #[test]
    fn managed_entry_requires_exact_version_and_contained_javascript() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("node_modules/@scope/adapter");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("index.js"), "").unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@scope/adapter","version":"1.2.3","bin":{"adapter":"index.js"}}"#,
        )
        .unwrap();
        assert!(installed_entry(root.path(), "@scope/adapter@1.2.3", "adapter").is_some());
        assert!(installed_entry(root.path(), "@scope/adapter@1.2.4", "adapter").is_none());
        for invalid in [
            "@scope/adapter@latest",
            "../adapter@1.2.3",
            "x@^1.2.3",
            "x@1.2.3/../../escape",
        ] {
            assert!(exact_package(invalid).is_none());
        }
        std::fs::write(root.path().join("escape.js"), "").unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@scope/adapter","version":"1.2.3","bin":{"adapter":"../../../escape.js"}}"#,
        )
        .unwrap();
        assert!(installed_entry(root.path(), "@scope/adapter@1.2.3", "adapter").is_none());
    }
}
