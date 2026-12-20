//! deploy — place registry binary distributions locally so they can be launched (H2-b, issue #38).
//!
//! Since we run executables downloaded from outside, **the download source, install location, and verification** are pinned here:
//!
//! - **Download source**: only the URL written in the JSON of the public ACP registry ([`crate::registry::REGISTRY_URL`]) as
//!   `distribution.binary.<os>-<arch>.archive`. mycoder never constructs or rewrites URLs.
//!   Fetching uses `curl` (`--proto =https`, redirects to https only). Non-https URLs are not downloaded.
//! - **Install location**: `<data>/external_agents/binary/<id>/<version>/<os>-<arch>/` ([`binary_root`],
//!   `paths::external_agents_dir`). Each version has its own folder, so an update never rewrites a running version.
//!   If the same version is already installed, it is not downloaded again (cached like npx version resolution). After installing a new version,
//!   keep only the previous version and delete older ones (so an old running thread is not pulled out from under it immediately).
//! - **Verification**: if the registry provides `sha256`, compare it with the downloaded archive's sha256 and discard mismatches without extracting.
//!   Without one, verification is impossible — the add screen and settings row say "no verification value available", and the completion marker records it too.
//! - **Extraction**: download into a temporary folder next to the install location and check entry names first (archives containing absolute paths or `..` are
//!   not extracted) → extract → verify the launch command is inside the install location → write the completion marker and publish by renaming.
//!   Even if it fails mid-way, partial results are never used (a folder without the marker counts as "not installed").
//!
//! Extraction uses the OS's `tar` (macOS / Windows bsdtar also reads zip) and `unzip` only for zip on Linux
//! (adding no new dependencies, like `curl`). Only sha256 verification uses a crate (`sha2`).

use crate::registry::BinaryDistribution;
use sha2::Digest as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The completion marker for an installed version (inside the install folder). Only folders with it count as "installed".
const MARKER: &str = ".mycoder-deployed.json";

/// The root where binaries are installed (`<data>/external_agents/binary`).
pub fn binary_root() -> Option<PathBuf> {
    Some(paths::external_agents_dir()?.join("binary"))
}

/// Why deployment failed (the UI puts it into words; acp_client has no i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeployError {
    /// The install location cannot be determined (e.g. the home directory is unknown).
    NoPlace,
    /// The id / version / platform contains characters unusable in a folder name.
    InvalidName(String),
    /// A non-https URL (not downloaded).
    InsecureUrl(String),
    /// Download failed (network, 404, etc.).
    Download { url: String, reason: String },
    /// The downloaded file's sha256 does not match the registry's value (discarded without extraction).
    ChecksumMismatch { expected: String, actual: String },
    /// The archive contains a name pointing outside the install location (not extracted).
    UnsafeArchive(String),
    /// Extraction failed (unrecognized archive format, tar / unzip failure).
    Extract(String),
    /// The launch command is missing from the extracted files (or points outside the install location).
    CommandMissing(String),
    /// A file read / write failure.
    Io(String),
}

impl std::fmt::Display for DeployError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeployError::NoPlace => write!(
                formatter,
                "cannot determine the install location for the binary"
            ),
            DeployError::InvalidName(name) => {
                write!(formatter, "cannot be used as a folder name: {name}")
            }
            DeployError::InsecureUrl(url) => {
                write!(formatter, "non-https URLs are not downloaded: {url}")
            }
            DeployError::Download { url, reason } => {
                write!(formatter, "cannot download {url}: {reason}")
            }
            DeployError::ChecksumMismatch { expected, actual } => write!(
                formatter,
                "sha256 mismatch (registry {expected} / downloaded {actual})"
            ),
            DeployError::UnsafeArchive(entry) => {
                write!(
                    formatter,
                    "archive with a name pointing outside the install location: {entry}"
                )
            }
            DeployError::Extract(reason) => write!(formatter, "cannot extract: {reason}"),
            DeployError::CommandMissing(cmd) => {
                write!(
                    formatter,
                    "launch command not found in the extracted files: {cmd}"
                )
            }
            DeployError::Io(reason) => write!(formatter, "{reason}"),
        }
    }
}

impl std::error::Error for DeployError {}

/// One installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    /// The launch command (an absolute path inside the install location).
    pub command: PathBuf,
    /// Whether sha256 was verified (`false` = the registry had no value).
    pub verified: bool,
    /// The installed version.
    pub version: String,
}

/// One deployment target (a registry id, version, and platform, plus its distribution).
pub struct BinaryTarget<'a> {
    pub id: &'a str,
    pub version: &'a str,
    /// The registry key (e.g. `darwin-aarch64`).
    pub platform: &'a str,
    pub distribution: &'a BinaryDistribution,
}

impl BinaryTarget<'_> {
    /// The install location for this version (`<root>/<id>/<version>/<platform>`). Names use only characters valid in folder names.
    pub fn directory(&self, root: &Path) -> Result<PathBuf, DeployError> {
        Ok(root
            .join(safe_component(self.id)?)
            .join(safe_component(self.version)?)
            .join(safe_component(self.platform)?))
    }

    /// The installed version, if any (only when both the completion marker and launch command exist). Just two file checks.
    pub fn installed(&self, root: &Path) -> Option<Deployed> {
        read_marker(&self.directory(root).ok()?)
    }

    /// Use the installed version if present; otherwise download, verify, extract, and install (**blocking, network**. Call in the background).
    pub fn deploy(&self, root: &Path) -> Result<Deployed, DeployError> {
        self.deploy_with(root, download_with_curl)
    }

    /// The body of [`Self::deploy`] (accepts a custom downloader; tests copy local files). It still checks that the URL is https,
    /// verifies sha256, and checks the extraction.
    pub fn deploy_with(
        &self,
        root: &Path,
        fetch: impl Fn(&str, &Path) -> Result<(), DeployError>,
    ) -> Result<Deployed, DeployError> {
        // Even if two threads in the same app start for the first time at once, download happens once (the later one uses the installed files).
        static DEPLOYING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = DEPLOYING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = self.directory(root)?;
        if let Some(deployed) = read_marker(&directory) {
            return Ok(deployed);
        }
        let url = self.distribution.archive.as_str();
        if !url.starts_with("https://") {
            return Err(DeployError::InsecureUrl(url.to_string()));
        }
        let agent_root = root.join(safe_component(self.id)?);
        std::fs::create_dir_all(&agent_root)
            .map_err(io_error("cannot create the install location"))?;
        let unique = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        );
        let download = agent_root.join(format!(".download-{unique}"));
        let staging = agent_root.join(format!(".staging-{unique}"));
        let result = self.stage(url, &download, &staging, &directory, &fetch);
        if let Err(error) = std::fs::remove_file(&download) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "cannot remove the downloaded archive: {}: {error}",
                    download.display()
                );
            }
        }
        match result {
            Ok(deployed) => {
                prune_other_versions(root, self.id, self.version, self.platform);
                Ok(deployed)
            }
            Err(error) => {
                if staging.exists() {
                    if let Err(cleanup) = std::fs::remove_dir_all(&staging) {
                        eprintln!(
                            "cannot remove the staging files: {}: {cleanup}",
                            staging.display()
                        );
                    }
                }
                Err(error)
            }
        }
    }

    /// Download → verify → extract → check the command → write the marker → publish by renaming.
    fn stage(
        &self,
        url: &str,
        download: &Path,
        staging: &Path,
        directory: &Path,
        fetch: &impl Fn(&str, &Path) -> Result<(), DeployError>,
    ) -> Result<Deployed, DeployError> {
        fetch(url, download)?;
        let expected = self
            .distribution
            .sha256
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase());
        if let Some(expected) = &expected {
            let actual = sha256_file(download)?;
            if &actual != expected {
                return Err(DeployError::ChecksumMismatch {
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        std::fs::create_dir_all(staging)
            .map_err(io_error("cannot create the extraction directory"))?;
        let relative = command_relative(&self.distribution.cmd)?;
        extract(download, url, staging, &relative)?;
        let command = staging.join(&relative);
        if !command.is_file() || !inside(&command, staging) {
            return Err(DeployError::CommandMissing(self.distribution.cmd.clone()));
        }
        make_executable(&command)?;
        let marker = serde_json::json!({
            "id": self.id,
            "version": self.version,
            "platform": self.platform,
            "url": url,
            "sha256": expected,
            "verified": expected.is_some(),
            "command": relative.to_string_lossy(),
        });
        std::fs::write(staging.join(MARKER), marker.to_string())
            .map_err(io_error("cannot write the completion marker"))?;
        let parent = directory
            .parent()
            .ok_or_else(|| DeployError::Io("install location has no parent".to_string()))?;
        std::fs::create_dir_all(parent).map_err(io_error("cannot create the version directory"))?;
        // A location without the marker (e.g. interrupted deletion) counts as not installed = clean it up first.
        if directory.exists() && read_marker(directory).is_none() {
            std::fs::remove_dir_all(directory)
                .map_err(io_error("cannot clean up a broken install location"))?;
        }
        if let Err(error) = std::fs::rename(staging, directory) {
            // Only when another mycoder installed the same version first, use its finished copy (discard our own).
            if let Some(deployed) = read_marker(directory) {
                if let Err(cleanup) = std::fs::remove_dir_all(staging) {
                    eprintln!(
                        "cannot remove the unused extraction: {}: {cleanup}",
                        staging.display()
                    );
                }
                return Ok(deployed);
            }
            return Err(DeployError::Io(format!(
                "cannot move into the install location: {}: {error}",
                directory.display()
            )));
        }
        read_marker(directory)
            .ok_or_else(|| DeployError::CommandMissing(self.distribution.cmd.clone()))
    }
}

/// Remove files downloaded for an agent that was removed (Settings' "Remove"; only **files placed by mycoder** under `<root>/<id>`).
/// Returns the number of versions (platform folders) removed.
///
/// - If `<root>/<id>` is a symlink, remove nothing (mycoder never creates symlinks in the install location, so it is user-placed;
///   and its target is outside the install location).
/// - Only remove `<version>/<os>-<arch>` folders that have the completion marker (`.mycoder-deployed.json`).
///   Folders without a marker, unknown files, and symlinks are left alone.
/// - In-progress files (`.staging-*` / `.download-*`) belong to mycoder and are removed.
/// - Do not follow symlinks when removing (`remove_dir_all` deletes inner symlinks as links and leaves targets untouched).
/// - Remove version folders and the `<id>` folder once empty (leave them if anything remains).
///
/// The caller must check whether the same id is still in use (e.g. it was re-added to settings) before calling.
pub fn remove_deployed(root: &Path, id: &str) -> Result<usize, DeployError> {
    let agent_root = root.join(safe_component(id)?);
    let metadata = match std::fs::symlink_metadata(&agent_root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(io_error("cannot read the install location")(error)),
    };
    if !metadata.is_dir() {
        // A symlink or a non-folder (user-placed). Not ours, so leave it alone.
        eprintln!(
            "{} is not a folder placed by mycoder, so it is not removed",
            agent_root.display()
        );
        return Ok(0);
    }
    let mut removed = 0;
    let entries =
        std::fs::read_dir(&agent_root).map_err(io_error("cannot read the install location"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if name.starts_with(".staging-") || name.starts_with(".download-") {
            let result = if kind.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                // A partially downloaded archive (a file). If it is a symlink, only the link is removed.
                std::fs::remove_file(&path)
            };
            result.map_err(io_error("cannot remove in-progress files"))?;
            continue;
        }
        if !kind.is_dir() {
            continue; // leave unknown files and symlinks alone
        }
        let platforms =
            std::fs::read_dir(&path).map_err(io_error("cannot read the version folder"))?;
        for platform in platforms.flatten() {
            let is_ours = platform.file_type().is_ok_and(|kind| kind.is_dir())
                && std::fs::symlink_metadata(platform.path().join(MARKER))
                    .is_ok_and(|marker| marker.is_file());
            if is_ours {
                std::fs::remove_dir_all(platform.path())
                    .map_err(io_error("cannot remove the version"))?;
                removed += 1;
            }
        }
        remove_if_empty(&path)?;
    }
    remove_if_empty(&agent_root)?;
    Ok(removed)
}

/// Remove a folder if it is empty (leave it if anything remains).
fn remove_if_empty(directory: &Path) -> Result<(), DeployError> {
    let empty = std::fs::read_dir(directory)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false);
    if empty {
        std::fs::remove_dir(directory).map_err(io_error("cannot remove the empty folder"))?;
    }
    Ok(())
}

/// Among installed versions for the same agent and platform, the newest one other than `except`
/// (used to launch the local version when downloading a newer one fails).
pub fn latest_other_installed(
    root: &Path,
    id: &str,
    platform: &str,
    except: &str,
) -> Option<Deployed> {
    let mut found: Vec<(std::time::SystemTime, Deployed)> = installed_versions(root, id, platform)
        .into_iter()
        .filter(|(version, _)| version != except)
        .filter_map(|(_, directory)| {
            let modified = std::fs::metadata(directory.join(MARKER))
                .and_then(|metadata| metadata.modified())
                .ok()?;
            Some((modified, read_marker(&directory)?))
        })
        .collect();
    found.sort_by_key(|left| std::cmp::Reverse(left.0));
    found.into_iter().next().map(|(_, deployed)| deployed)
}

/// All installed versions (read-only; used by the Settings AI Agents page for "current version"). Only those with the completion marker.
pub fn deployed_versions(root: &Path, id: &str, platform: &str) -> Vec<Deployed> {
    installed_versions(root, id, platform)
        .into_iter()
        .filter_map(|(_, directory)| read_marker(&directory))
        .collect()
}

/// Those under `<root>/<id>/*/<platform>` that have the completion marker (version name and install location).
fn installed_versions(root: &Path, id: &str, platform: &str) -> Vec<(String, PathBuf)> {
    let (Ok(id), Ok(platform)) = (safe_component(id), safe_component(platform)) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(root.join(id)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let version = entry.file_name().to_string_lossy().into_owned();
            if version.starts_with('.') {
                return None; // in-progress entries (.staging- / .download-)
            }
            let directory = entry.path().join(platform);
            directory
                .join(MARKER)
                .is_file()
                .then_some((version, directory))
        })
        .collect()
}

/// After installing a new version, keep only `keep` and the previous version (by marker time) and delete the rest. Launch continues even if deletion fails.
fn prune_other_versions(root: &Path, id: &str, keep: &str, platform: &str) {
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = installed_versions(root, id, platform)
        .into_iter()
        .filter(|(version, _)| version != keep)
        .map(|(_, directory)| {
            let modified = std::fs::metadata(directory.join(MARKER))
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (modified, directory)
        })
        .collect();
    others.sort_by_key(|left| std::cmp::Reverse(left.0));
    for (_, directory) in others.into_iter().skip(1) {
        if let Err(error) = std::fs::remove_dir_all(&directory) {
            eprintln!(
                "cannot remove an old version: {}: {error}",
                directory.display()
            );
            continue;
        }
        // Remove the version folder too if it becomes empty (it stays if other platforms remain).
        if let Some(version_directory) = directory.parent() {
            let empty = std::fs::read_dir(version_directory)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            if empty {
                if let Err(error) = std::fs::remove_dir(version_directory) {
                    eprintln!(
                        "cannot remove the old version folder: {}: {error}",
                        version_directory.display()
                    );
                }
            }
        }
    }
}

/// Read the completion marker (`Some` only when both the marker and launch command exist).
fn read_marker(directory: &Path) -> Option<Deployed> {
    let text = std::fs::read_to_string(directory.join(MARKER)).ok()?;
    let marker: serde_json::Value = serde_json::from_str(&text).ok()?;
    let relative = command_relative(marker.get("command")?.as_str()?).ok()?;
    let command = directory.join(relative);
    command.is_file().then(|| Deployed {
        command,
        verified: marker
            .get("verified")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        version: marker
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

/// Whether the resolved `path` (after following symlinks) is inside `directory`. This check prevents a symlink in the archive from launching an executable outside the install location;
/// the launch command is verified here.
fn inside(path: &Path, directory: &Path) -> bool {
    match (paths::canonicalize(path), paths::canonicalize(directory)) {
        (Ok(path), Ok(directory)) => path.starts_with(directory),
        _ => false,
    }
}

/// Whether a name is usable as a folder name (only alphanumerics and `.` `_` `-` `+`; `.` / `..` / empty are rejected). Registry ids, versions, and
/// platform keys are written by others, so names that point outside the install location are not allowed.
fn safe_component(name: &str) -> Result<&str, DeployError> {
    let allowed = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-+".contains(character));
    if allowed {
        Ok(name)
    } else {
        Err(DeployError::InvalidName(name.to_string()))
    }
}

/// Convert a registry `cmd` (`./amp-acp`, `./dist-package/cursor-agent`, `./goose-package\goose.exe`) into a relative path
/// inside the install location. Both `/` and `\` are treated as separators; `..` and absolute paths are rejected.
fn command_relative(cmd: &str) -> Result<PathBuf, DeployError> {
    let mut relative = PathBuf::new();
    for part in cmd.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err(DeployError::CommandMissing(cmd.to_string())),
            part if part.contains(':') => return Err(DeployError::CommandMissing(cmd.to_string())),
            part => relative.push(part),
        }
    }
    if relative.as_os_str().is_empty() || cmd.starts_with('/') || cmd.starts_with('\\') {
        return Err(DeployError::CommandMissing(cmd.to_string()));
    }
    Ok(relative)
}

/// The archive format (determined by the last name in the URL).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Tar,
    Zip,
    /// Not an archive but the executable itself (no extension or `.exe`).
    Raw,
    /// An unrecognized format (e.g. a single-file `.gz` / `.dmg`).
    Unsupported,
}

fn archive_kind(url: &str) -> ArchiveKind {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    const TAR: [&str; 9] = [
        ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz", ".tar.zst", ".tar",
    ];
    const UNSUPPORTED: [&str; 9] = [
        ".gz", ".bz2", ".xz", ".zst", ".7z", ".rar", ".dmg", ".pkg", ".msi",
    ];
    if name.ends_with(".zip") {
        ArchiveKind::Zip
    } else if TAR.iter().any(|extension| name.ends_with(extension)) {
        ArchiveKind::Tar
    } else if UNSUPPORTED
        .iter()
        .any(|extension| name.ends_with(extension))
    {
        ArchiveKind::Unsupported
    } else {
        ArchiveKind::Raw
    }
}

/// Whether entry names in the archive stay inside the install location (reject absolute paths, drive letters, and `..`).
fn check_entries(entries: &[String]) -> Result<(), DeployError> {
    for entry in entries {
        let absolute =
            entry.starts_with('/') || entry.starts_with('\\') || entry.chars().nth(1) == Some(':');
        let escapes = entry.split(['/', '\\']).any(|part| part == "..");
        if absolute || escapes {
            return Err(DeployError::UnsafeArchive(entry.clone()));
        }
    }
    Ok(())
}

/// The `tar` executable.
fn tar_program() -> PathBuf {
    PathBuf::from("tar")
}

/// Extract (after checking entry names first). A non-archive executable is placed under the name from `cmd`.
pub(crate) fn extract(
    archive: &Path,
    url: &str,
    destination: &Path,
    command: &Path,
) -> Result<(), DeployError> {
    // GNU tar cannot read zip, so use unzip (the macOS / Windows bsdtar path is legacy).
    let zip_with_unzip = true;
    match archive_kind(url) {
        ArchiveKind::Unsupported => Err(DeployError::Extract(format!(
            "unrecognized archive format: {url}"
        ))),
        ArchiveKind::Raw => {
            let target = destination.join(command);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(io_error("cannot create the executable's install location"))?;
            }
            std::fs::copy(archive, &target).map_err(io_error("cannot place the executable"))?;
            Ok(())
        }
        ArchiveKind::Zip if zip_with_unzip => {
            let listing = run(child_process::command("unzip").arg("-Z1").arg(archive))?;
            check_entries(&lines(&listing))?;
            run(child_process::command("unzip")
                .args(["-q", "-o"])
                .arg(archive)
                .arg("-d")
                .arg(destination))?;
            Ok(())
        }
        ArchiveKind::Tar | ArchiveKind::Zip => {
            let listing = run(child_process::command(tar_program())
                .arg("-tf")
                .arg(archive))?;
            check_entries(&lines(&listing))?;
            run(child_process::command(tar_program())
                .arg("-xf")
                .arg(archive)
                .arg("-C")
                .arg(destination))?;
            Ok(())
        }
    }
}

fn lines(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Run a command and return its stdout (failures become extraction errors with stderr attached).
fn run(command: &mut Command) -> Result<Vec<u8>, DeployError> {
    let output = command
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| DeployError::Extract(format!("cannot launch {command:?}: {error}")))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(DeployError::Extract(format!(
            "{command:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Add execute permission to the launch command (it may be missing in a zip).
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), DeployError> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = std::fs::metadata(path)
        .map_err(io_error("cannot read the executable"))?
        .permissions();
    permissions.set_mode(permissions.mode() | 0o755);
    std::fs::set_permissions(path, permissions).map_err(io_error("cannot add execute permission"))
}

/// On Windows, executability is determined by the extension (there is no permission bit), so do nothing.
#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), DeployError> {
    Ok(())
}

/// The sha256 of a file (lowercase hex). Even large archives are read in 64KB chunks.
pub(crate) fn sha256_file(path: &Path) -> Result<String, DeployError> {
    let mut file =
        std::fs::File::open(path).map_err(io_error("cannot open the downloaded archive"))?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(io_error("cannot read the downloaded archive"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Download with `curl` (https only, including redirects; stalled transfers time out after 60 seconds).
pub(crate) fn download_with_curl(url: &str, destination: &Path) -> Result<(), DeployError> {
    if !url.starts_with("https://") {
        return Err(DeployError::InsecureUrl(url.to_string()));
    }
    let output = child_process::command("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "30",
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "-H",
            "User-Agent: mycoder",
            "-o",
        ])
        .arg(destination)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| DeployError::Download {
            url: url.to_string(),
            reason: format!("cannot launch curl: {error}"),
        })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(DeployError::Download {
            url: url.to_string(),
            reason: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

fn io_error(context: &'static str) -> impl Fn(std::io::Error) -> DeployError {
    move |error| DeployError::Io(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    // Ignored test: a_real_registry_binary_is_deployed_and_initializes downloads a registry binary
    // over the network. Opt-in only:
    // MYCODER_ACP_REGISTRY_CACHE=… cargo test -p acp_client --lib deploy::tests::a_real_registry_binary_is_deployed_and_initializes -- --ignored
    use super::*;

    /// A scratch install location (separate per test, removed afterwards).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "mycoder-deploy-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&path).expect("can create the install location");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                eprintln!("cannot remove the test install location: {error}");
            }
        }
    }

    fn distribution(archive: &str, cmd: &str, sha256: Option<String>) -> BinaryDistribution {
        BinaryDistribution {
            archive: archive.to_string(),
            cmd: cmd.to_string(),
            args: vec!["acp".to_string()],
            env: Default::default(),
            sha256,
        }
    }

    /// Pretend a local file was "downloaded" (no network). Only used by unix tests.
    #[cfg(unix)]
    fn copy_from(source: PathBuf) -> impl Fn(&str, &Path) -> Result<(), DeployError> {
        move |_url, destination| {
            std::fs::copy(&source, destination)
                .map(|_| ())
                .map_err(|error| DeployError::Io(error.to_string()))
        }
    }

    /// Build an archive with `tar -czf` (`files` are relative paths and contents inside the install location). Only unix tests use this.
    #[cfg(unix)]
    fn tar_gz(scratch: &Scratch, files: &[(&str, &str)]) -> PathBuf {
        let content = scratch.0.join("content");
        for (relative, text) in files {
            let path = content.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("can create");
            std::fs::write(&path, text).expect("can write");
        }
        let archive = scratch.0.join("agent.tar.gz");
        let status = child_process::command(tar_program())
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg(".")
            .status()
            .expect("can launch tar");
        assert!(status.success(), "can create the archive");
        archive
    }

    /// The install location for an OS / arch is split by id, version, and key, using only folder-name-safe names (never pointing outside).
    #[test]
    fn the_place_is_per_id_version_and_platform() {
        let binary = distribution("https://example.invalid/a.tar.gz", "./amp-acp", None);
        let target = BinaryTarget {
            id: "amp-acp",
            version: "0.9.0",
            platform: "darwin-aarch64",
            distribution: &binary,
        };
        assert_eq!(
            target.directory(Path::new("/root")),
            Ok(PathBuf::from("/root/amp-acp/0.9.0/darwin-aarch64"))
        );
        for bad in ["..", "../x", "a/b", ".hidden", ""] {
            let target = BinaryTarget {
                id: bad,
                version: "0.9.0",
                platform: "darwin-aarch64",
                distribution: &binary,
            };
            assert!(target.directory(Path::new("/root")).is_err(), "{bad:?}");
        }
        assert_eq!(
            command_relative("./dist-package/cursor-agent"),
            Ok(PathBuf::from("dist-package").join("cursor-agent"))
        );
        assert_eq!(
            command_relative("./goose-package\\goose.exe"),
            Ok(PathBuf::from("goose-package").join("goose.exe"))
        );
        assert_eq!(
            command_relative("amp-acp.exe"),
            Ok(PathBuf::from("amp-acp.exe"))
        );
        for bad in ["../evil", "/usr/bin/sh", "C:\\x.exe", "./"] {
            assert!(command_relative(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn archives_are_told_apart_by_their_name() {
        assert_eq!(archive_kind("https://x/a.tar.gz"), ArchiveKind::Tar);
        assert_eq!(archive_kind("https://x/a.tar.bz2"), ArchiveKind::Tar);
        assert_eq!(archive_kind("https://x/a.zip?download=1"), ArchiveKind::Zip);
        assert_eq!(
            archive_kind("https://x/sigit-linux-amd64"),
            ArchiveKind::Raw
        );
        assert_eq!(
            archive_kind("https://x/sigit-win-amd64.exe"),
            ArchiveKind::Raw
        );
        assert_eq!(archive_kind("https://x/agent.gz"), ArchiveKind::Unsupported);
        assert_eq!(
            archive_kind("https://x/agent.dmg"),
            ArchiveKind::Unsupported
        );
    }

    /// Do not extract if an entry in the archive points outside the install location.
    #[test]
    fn entries_outside_the_place_are_refused() {
        let ok = vec![
            "./".to_string(),
            "./bin/agent".to_string(),
            "lib/a..b".to_string(),
        ];
        assert_eq!(check_entries(&ok), Ok(()));
        for bad in [
            "../evil",
            "bin/../../evil",
            "/etc/passwd",
            "\\\\server\\x",
            "C:\\evil",
        ] {
            assert_eq!(
                check_entries(&[bad.to_string()]),
                Err(DeployError::UnsafeArchive(bad.to_string())),
                "{bad}"
            );
        }
    }

    /// Verification: install if the sha256 matches the registry and never download again; on mismatch, discard without extracting
    /// (leaving nothing in the install location). Non-https URLs are not downloaded.
    #[cfg(unix)]
    #[test]
    fn a_binary_is_verified_extracted_and_reused() {
        let scratch = Scratch::new("verified");
        let archive = tar_gz(&scratch, &[("bin/fake-acp", "#!/bin/sh\necho ok\n")]);
        let sha256 = sha256_file(&archive).expect("can compute sha256");
        let root = scratch.0.join("binary");
        let good = distribution(
            "https://example.invalid/fake-acp.tar.gz",
            "./bin/fake-acp",
            Some(sha256.to_ascii_uppercase()),
        );
        let target = BinaryTarget {
            id: "fake-acp",
            version: "1.0.0",
            platform: "darwin-aarch64",
            distribution: &good,
        };
        assert_eq!(target.installed(&root), None, "not installed yet");
        let deployed = target
            .deploy_with(&root, copy_from(archive.clone()))
            .expect("can install");
        assert!(deployed.verified, "an uppercase value also verifies");
        assert_eq!(deployed.version, "1.0.0");
        assert_eq!(
            deployed.command,
            root.join("fake-acp/1.0.0/darwin-aarch64/bin/fake-acp")
        );
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&deployed.command)
                .expect("exists")
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "is executable");
        }
        assert_eq!(target.installed(&root), Some(deployed.clone()));
        // If installed, do not download again (the downloader is not called).
        let again = target
            .deploy_with(&root, |_url: &str, _destination: &Path| {
                panic!("must not download again")
            })
            .expect("uses the installed files");
        assert_eq!(again, deployed);

        // A mismatched sha256 is not extracted.
        let wrong = distribution(
            "https://example.invalid/fake-acp.tar.gz",
            "./bin/fake-acp",
            Some("00".repeat(32)),
        );
        let mismatched = BinaryTarget {
            id: "fake-acp",
            version: "2.0.0",
            platform: "darwin-aarch64",
            distribution: &wrong,
        };
        match mismatched.deploy_with(&root, copy_from(archive.clone())) {
            Err(DeployError::ChecksumMismatch { expected, actual }) => {
                assert_eq!(expected, "00".repeat(32));
                assert_eq!(actual, sha256);
            }
            other => panic!("verification failed: {other:?}"),
        }
        assert!(!root.join("fake-acp/2.0.0").exists(), "install nothing");
        let leftovers: Vec<_> = std::fs::read_dir(root.join("fake-acp"))
            .expect("can read")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leave no in-progress files: {leftovers:?}"
        );
        // Fallback when downloading a newer version fails (the newest local version).
        assert_eq!(
            latest_other_installed(&root, "fake-acp", "darwin-aarch64", "2.0.0"),
            Some(deployed)
        );

        let insecure = distribution("http://example.invalid/a.tar.gz", "./bin/fake-acp", None);
        let target = BinaryTarget {
            id: "fake-acp",
            version: "3.0.0",
            platform: "darwin-aarch64",
            distribution: &insecure,
        };
        assert_eq!(
            target.deploy_with(&root, copy_from(archive)),
            Err(DeployError::InsecureUrl(
                "http://example.invalid/a.tar.gz".to_string()
            ))
        );
    }

    /// Do not install if the launch command is a symlink in the archive pointing outside the install location.
    #[cfg(unix)]
    #[test]
    fn a_command_linking_outside_the_place_is_refused() {
        let scratch = Scratch::new("symlink");
        let content = scratch.0.join("content");
        std::fs::create_dir_all(&content).expect("can create");
        std::os::unix::fs::symlink("/bin/sh", content.join("agent"))
            .expect("can create the symlink");
        let archive = scratch.0.join("agent.tar.gz");
        let status = child_process::command(tar_program())
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg("agent")
            .status()
            .expect("can launch tar");
        assert!(status.success());
        let binary = distribution("https://example.invalid/agent.tar.gz", "./agent", None);
        let target = BinaryTarget {
            id: "linked",
            version: "1.0.0",
            platform: "darwin-aarch64",
            distribution: &binary,
        };
        let root = scratch.0.join("binary");
        assert_eq!(
            target.deploy_with(&root, copy_from(archive)),
            Err(DeployError::CommandMissing("./agent".to_string()))
        );
        assert_eq!(target.installed(&root), None, "install nothing");
    }

    /// Remove: delete only versions installed by mycoder (folders with a marker) and in-progress files, plus folders left empty.
    /// Symlink targets from the archive (outside the install location), user-placed files, and folders without a marker are left alone.
    #[cfg(unix)]
    #[test]
    fn removing_an_agent_deletes_only_what_mycoder_placed() {
        let scratch = Scratch::new("remove");
        let root = scratch.0.join("binary");
        let outside = scratch.0.join("outside");
        std::fs::create_dir_all(&outside).expect("can create");
        std::fs::write(outside.join("keep.txt"), "keep").expect("can write");
        // A version whose archive contains a symlink pointing outside the install location (extraction still installs it).
        let content = scratch.0.join("content");
        std::fs::create_dir_all(&content).expect("can create");
        std::fs::write(content.join("agent"), "#!/bin/sh\n").expect("can write");
        std::os::unix::fs::symlink(&outside, content.join("linked"))
            .expect("can create the symlink");
        let archive = scratch.0.join("agent.tar.gz");
        let status = child_process::command(tar_program())
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg(".")
            .status()
            .expect("can launch tar");
        assert!(status.success());
        for version in ["1.0.0", "1.1.0"] {
            let binary = distribution("https://example.invalid/agent.tar.gz", "./agent", None);
            BinaryTarget {
                id: "amp-acp",
                version,
                platform: "darwin-aarch64",
                distribution: &binary,
            }
            .deploy_with(&root, copy_from(archive.clone()))
            .expect("can install");
        }
        let agent_root = root.join("amp-acp");
        assert!(agent_root.join("1.1.0/darwin-aarch64/linked").is_symlink());
        // Interrupted files, a user-placed file, and a folder without a marker.
        std::fs::create_dir_all(agent_root.join(".staging-1-2")).expect("can create");
        std::fs::write(agent_root.join(".download-1-2"), "partial").expect("can write");
        std::fs::write(agent_root.join("notes.txt"), "mine").expect("can write");
        std::fs::create_dir_all(agent_root.join("2.0.0/linux-x86_64")).expect("can create");
        std::fs::write(agent_root.join("2.0.0/linux-x86_64/tool"), "mine").expect("can write");

        assert_eq!(
            remove_deployed(&root, "amp-acp"),
            Ok(2),
            "the two marked versions"
        );
        assert!(!agent_root.join("1.0.0").exists());
        assert!(!agent_root.join("1.1.0").exists());
        assert!(!agent_root.join(".staging-1-2").exists());
        assert!(!agent_root.join(".download-1-2").exists());
        assert!(
            outside.join("keep.txt").exists(),
            "do not remove the symlink target (outside the install location)"
        );
        assert!(
            agent_root.join("notes.txt").exists(),
            "keep user-placed files"
        );
        assert!(agent_root.join("2.0.0/linux-x86_64/tool").exists());

        // Once the user's file is removed, the next pass removes the id folder as well.
        std::fs::remove_file(agent_root.join("notes.txt")).expect("can remove");
        std::fs::remove_dir_all(agent_root.join("2.0.0")).expect("can remove");
        assert_eq!(remove_deployed(&root, "amp-acp"), Ok(0));
        assert!(!agent_root.exists(), "remove the id folder once empty");
        assert_eq!(
            remove_deployed(&root, "amp-acp"),
            Ok(0),
            "do nothing if absent"
        );
    }

    /// Remove: if the id folder is a symlink, do not delete its target (outside the install location). Names pointing outside the install location are
    /// not accepted for an id.
    #[cfg(unix)]
    #[test]
    fn removing_never_reaches_outside_the_place() {
        let scratch = Scratch::new("remove-outside");
        let root = scratch.0.join("binary");
        let outside = scratch.0.join("outside");
        std::fs::create_dir_all(outside.join("1.0.0/darwin-aarch64")).expect("can create");
        std::fs::write(outside.join("1.0.0/darwin-aarch64").join(MARKER), "{}").expect("can write");
        std::fs::create_dir_all(&root).expect("can create");
        std::os::unix::fs::symlink(&outside, root.join("linked-agent"))
            .expect("can create the symlink");
        assert_eq!(remove_deployed(&root, "linked-agent"), Ok(0));
        assert!(
            outside.join("1.0.0/darwin-aarch64").join(MARKER).exists(),
            "do not touch the symlink target"
        );
        for bad in ["..", "../outside", "a/b", ""] {
            assert!(remove_deployed(&root, bad).is_err(), "{bad:?}");
        }
        assert!(outside.exists());
    }

    /// Install items with no verification value without checking, and record that in the marker. A non-archive executable is placed under the name from `cmd`.
    /// Installing a new version keeps only the previous version and deletes older ones.
    #[cfg(unix)]
    #[test]
    fn unverified_raw_binaries_are_marked_and_old_versions_pruned() {
        let scratch = Scratch::new("raw");
        let raw = scratch.0.join("sigit-linux-amd64");
        std::fs::write(&raw, "#!/bin/sh\necho ok\n").expect("can write");
        let root = scratch.0.join("binary");
        let mut versions = Vec::new();
        for version in ["1.0.0", "1.1.0", "1.2.0"] {
            let binary = distribution(
                "https://example.invalid/sigit-linux-amd64",
                "./sigit-linux-amd64",
                None,
            );
            let target = BinaryTarget {
                id: "sigit",
                version,
                platform: "linux-x86_64",
                distribution: &binary,
            };
            let deployed = target
                .deploy_with(&root, copy_from(raw.clone()))
                .expect("can install");
            assert!(!deployed.verified, "no value means no verification");
            assert!(deployed.command.ends_with("sigit-linux-amd64"));
            versions.push(version);
            // "Newest" is decided by marker timestamps, so wait a little to avoid equal timestamps.
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !root.join("sigit/1.0.0").exists(),
            "the version two back is removed"
        );
        assert!(
            root.join("sigit/1.1.0/linux-x86_64").exists(),
            "keep the previous version"
        );
        assert!(root.join("sigit/1.2.0/linux-x86_64").exists());
        // The Settings "current version": read installed versions from markers (including whether they were verified).
        let mut deployed: Vec<(String, bool)> = deployed_versions(&root, "sigit", "linux-x86_64")
            .into_iter()
            .map(|deployed| (deployed.version, deployed.verified))
            .collect();
        deployed.sort();
        assert_eq!(
            deployed,
            vec![("1.1.0".to_string(), false), ("1.2.0".to_string(), false)]
        );
        assert!(deployed_versions(&root, "sigit", "darwin-aarch64").is_empty());
        assert!(deployed_versions(&root, "../sigit", "linux-x86_64").is_empty());
    }

    /// Real check (**hits the network, run manually**): from the registry cache (`MYCODER_ACP_REGISTRY_CACHE`),
    /// download the binary for this machine of `MYCODER_DEPLOY_PROBE` (default `amp-acp`) into a temporary folder,
    /// verify and extract it, point HOME at a temporary folder, and send only `initialize` (no session or prompt).
    ///
    /// `MYCODER_ACP_REGISTRY_CACHE=… cargo test -p acp_client real_registry_binary -- --ignored --nocapture`
    #[test]
    #[ignore = "hits the network (downloads a registry binary)"]
    fn a_real_registry_binary_is_deployed_and_initializes() {
        use std::io::{BufRead as _, Write as _};
        let Some(registry) = crate::registry::load_cached() else {
            eprintln!("no registry cache (MYCODER_ACP_REGISTRY_CACHE)");
            return;
        };
        let id = std::env::var("MYCODER_DEPLOY_PROBE").unwrap_or_else(|_| "amp-acp".to_string());
        let entry = registry.agent(&id).expect("is in the registry");
        let Some(crate::registry::Launch::Binary {
            platform,
            distribution,
        }) = entry.launch()
        else {
            panic!("{id}: no binary for this machine");
        };
        let scratch = Scratch::new("real");
        let target = BinaryTarget {
            id: &entry.id,
            version: &entry.version,
            platform: &platform,
            distribution: &distribution,
        };
        let started = std::time::Instant::now();
        let deployed = target
            .deploy(&scratch.0.join("binary"))
            .expect("can install");
        println!(
            "  installed: {} ({:.1}s, verified {})",
            deployed.command.display(),
            started.elapsed().as_secs_f32(),
            deployed.verified
        );
        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home).expect("can create HOME");
        let mut child = child_process::command(&deployed.command)
            .args(&distribution.args)
            .envs(&distribution.env)
            .env("HOME", &home)
            .current_dir(&home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("can launch");
        let mut stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":0,"method":"initialize","params":{{"protocolVersion":1,"clientCapabilities":{{}}}}}}"#
        )
        .expect("can send");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = std::io::BufReader::new(stdout).read_line(&mut line);
            if sender.send(read.map(|_| line)).is_err() {
                eprintln!("the response receiver is gone");
            }
        });
        let answer = receiver.recv_timeout(std::time::Duration::from_secs(30));
        if let Err(error) = child.kill() {
            eprintln!("cannot stop: {error}");
        }
        if let Err(error) = child.wait() {
            eprintln!("cannot wait: {error}");
        }
        let answer = answer
            .expect("answers within 30 seconds")
            .expect("can read");
        println!("  initialize response: {}", answer.trim());
        let value: serde_json::Value = serde_json::from_str(answer.trim()).expect("JSON-RPC");
        assert!(
            value.get("result").is_some(),
            "initialize returns a result: {answer}"
        );
    }

    /// Production check: package a fake agent (a shell that starts a Python ACP server) into an archive, install it,
    /// and drive `initialize` → `session/new` with the installed command (no prompt, no network).
    #[cfg(unix)]
    #[test]
    fn a_deployed_binary_opens_a_session() {
        let Some(python) = crate::find_in_path("python3") else {
            eprintln!("skipping because python3 is not on PATH");
            return;
        };
        let scratch = Scratch::new("session");
        let agent = format!(
            "#!/bin/sh\nexec '{}' -c '{}' \"$@\"\n",
            python.display(),
            r#"
import json, sys
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    rid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": 1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "binary-1"}}), flush=True)
"#
        );
        let archive = tar_gz(&scratch, &[("fake-acp", agent.as_str())]);
        let binary = distribution(
            "https://example.invalid/fake-acp.tar.gz",
            "./fake-acp",
            Some(sha256_file(&archive).expect("sha256")),
        );
        let target = BinaryTarget {
            id: "fake-acp",
            version: "1.0.0",
            platform: "darwin-aarch64",
            distribution: &binary,
        };
        let deployed = target
            .deploy_with(&scratch.0.join("binary"), copy_from(archive))
            .expect("can install");
        let command = crate::AgentCommand::new(deployed.command, Vec::new(), std::env::temp_dir());
        let opened = futures::executor::block_on(crate::probe_session(
            &command,
            // The deadline is an upper bound to avoid hanging; on success we return as soon as it arrives. A test with the same shape,
            // `custom::tests::a_custom_agent_opens_a_session`, failed on Windows CI after more than 10 seconds.
            std::time::Duration::from_secs(60),
        ));
        assert!(
            opened,
            "the installed command completes initialize → session/new"
        );
    }
}
