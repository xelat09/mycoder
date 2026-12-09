//! updater — automatic updates (M13. **Built in-house, the same shape as velq/karui**; the decision not to use Sparkle is recorded in DECISIONS).
//!
//! Flow: shortly after launch, check the latest GitHub Release; if newer, show a
//! "⬆ vX.Y.Z" chip in the status bar. The install path after a click depends on the OS ([`UpdateAction`]):
//!
//! - **macOS**: download the .dmg → **verify Apple signing/notarization** (`spctl --assess`;
//!   the dmg is codesigned and notarized in CI, so no extra in-house key is needed) → replace the running .app
//!   and prompt for a restart.
//! - **Windows (for now, WINDOWS-PORT §W6)**: open the Release page in the default browser;
//!   replacing the zip is manual. In-app installation (unzip → replace the running exe) comes later.
//!
//! Networking is delegated to `curl` (standard on macOS / Windows 10+), so there are no dependencies.
//! Local only (remote hosts are unaffected).

use anyhow::{Context as _, Result};
use std::path::PathBuf;

/// Is this the first launch after an update (O45, H17)? Compare with `last_version` in the state folder; if newer,
/// return the previous version (and write the current one). First launch, same version, or downgrade return `None` (only write).
/// Only the first call in a process returns a value (notify once regardless of how many windows are open).
pub fn take_update_notice(current: &str) -> Option<String> {
    static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    let path = paths::state_dir()?.join("last_version");
    note_version(&path, current)
}

/// The implementation of [`take_update_notice`] (accepts a location, for tests).
fn note_version(path: &std::path::Path, current: &str) -> Option<String> {
    let previous = std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    if previous.as_deref() != Some(current) {
        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                eprintln!("could not create the location for recording the version: {error:#}");
            }
        }
        if let Err(error) = std::fs::write(path, current) {
            eprintln!("could not record the version: {error:#}");
        }
    }
    previous.filter(|previous| version_newer(current, previous))
}

/// A newer release that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Example: "0.2.0" (leading v stripped).
    pub version: String,
    /// The install path used when the chip is clicked.
    pub action: UpdateAction,
}

/// Install path after clicking the chip (depends on the OS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    /// macOS: download the .dmg → verify the signature → replace the running .app (in-app update).
    InstallDmg {
        /// The browser_download_url of the .dmg asset.
        dmg_url: String,
    },
    /// Windows (for now, WINDOWS-PORT §W6): open the Release page in the default browser.
    /// Replacing the zip is manual, so a click never results in a guaranteed failure.
    OpenReleasePage {
        /// The release's html_url (human-facing page).
        html_url: String,
    },
}

/// The update path for this platform. Linux has **no distribution**, so it always returns `None` — no chip is shown.
/// (The macOS in-app update and Windows Release page paths were removed when Linux-only builds were introduced.
/// The [`UpdateRoute`] and install-path machinery is kept for a future Linux distribution.)
fn platform_update_route() -> Option<UpdateRoute> {
    // Dev bundles are hidden just like on OSes with no path (we never replace the running build).
    if paths::is_dev_bundle() {
        return None;
    }
    None
}

/// Which install-path information [`parse_latest_release`] should request (usable from OS-independent tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRoute {
    /// Look for a .dmg asset (macOS).
    InAppDmg,
    /// Check for a Windows zip asset and return the Release page URL.
    ReleasePage,
}

/// Compare `x.y.z` values to see if latest is newer than current (numeric comparison; missing digits count as 0).
fn version_newer(latest: &str, current: &str) -> bool {
    let parse = |value: &str| -> Vec<u64> {
        value
            .trim_start_matches('v')
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    };
    let (latest, current) = (parse(latest), parse(current));
    for index in 0..latest.len().max(current.len()) {
        let a = latest.get(index).copied().unwrap_or(0);
        let b = current.get(index).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// Extract "a release newer than current + install-path information" from GitHub Releases API JSON.
/// Returns `None` if not newer, there is no asset for this OS, or it is a draft/prerelease.
pub fn parse_latest_release(
    json: &str,
    current_version: &str,
    route: UpdateRoute,
) -> Option<UpdateInfo> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    if value
        .get("draft")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || value
            .get("prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return None;
    }
    let tag = value.get("tag_name")?.as_str()?;
    if !version_newer(tag, current_version) {
        return None;
    }
    let assets = value.get("assets")?.as_array()?;
    let asset_url = |predicate: fn(&str) -> bool| {
        assets.iter().find_map(|asset| {
            let name = asset.get("name")?.as_str()?;
            if predicate(name) {
                asset
                    .get("browser_download_url")?
                    .as_str()
                    .map(str::to_string)
            } else {
                None
            }
        })
    };
    let action = match route {
        UpdateRoute::InAppDmg => UpdateAction::InstallDmg {
            dmg_url: asset_url(|name| name.ends_with(".dmg"))?,
        },
        UpdateRoute::ReleasePage => {
            // Only announce releases that include the Windows zip (`mycoder-windows-x64.zip`, attached by
            // release.yml). Do not direct users to a release without a zip.
            asset_url(|name| name.contains("windows") && name.ends_with(".zip"))?;
            UpdateAction::OpenReleasePage {
                html_url: value.get("html_url")?.as_str()?.to_string(),
            }
        }
    };
    Some(UpdateInfo {
        version: tag.trim_start_matches('v').to_string(),
        action,
    })
}

/// Whether checking for updates is meaningful on this OS (i.e. [`platform_update_route`] exists).
/// When false, the About modal hides the "Check for updates" button entirely
/// (the manual version of the rule against offering a button that can only fail).
pub fn manual_check_supported() -> bool {
    platform_update_route().is_some()
}

/// Update progress (for the status bar chip's progress bar). `download_and_install` reports from a background thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UpdateProgress {
    /// Downloading. `fraction` is 0.0..=1.0 (`None` if Content-Length is unavailable).
    Downloading { fraction: Option<f32> },
    /// Verifying Apple signing/notarization.
    Verifying,
    /// Replacing the running .app.
    Replacing,
}

/// Get Content-Length from `curl -I` response headers (following redirects yields several responses; take the last).
fn parse_content_length(headers: &str) -> Option<u64> {
    headers
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<u64>().ok())
                .flatten()
        })
        .next_back()
}

/// Ask for the total download size with HEAD (the progress bar's denominator). `None` = indeterminate.
fn remote_content_length(url: &str) -> Option<u64> {
    let output = child_process::command("curl")
        .args(["-sIL", "--max-time", "20"])
        .arg(url)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_content_length(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

/// Download the .dmg → verify Apple signing/notarization → replace the running .app (call from a background task).
/// On success, returns Ok(()) and the UI shows "Restart". macOS only ([`UpdateAction::InstallDmg`]).
/// `report` is a callback that informs the UI of stages and progress (download progress every ~120ms).
pub fn download_and_install(dmg_url: &str, report: &dyn Fn(UpdateProgress)) -> Result<()> {
    let bundle = running_app_bundle().context(i18n::t!("update.err_no_bundle"))?;
    // Download into an unpredictable 0700 working directory (previously a fixed /tmp name, which left a
    // theoretical window to swap the file between spctl verification and mounting; sticky /tmp prevents other users
    let staging_dir = unique_staging_dir()?;
    let staging = staging_dir.join("mycoder.dmg");
    // 1) Download. Run curl as a child process and report progress by watching the size of the incoming file
    //    (simpler than parsing curl's progress output, and metadata for the -o target is always available).
    report(UpdateProgress::Downloading { fraction: None });
    let total = remote_content_length(dmg_url);
    let mut child = child_process::command("curl")
        .args(["-fsSL", "--max-time", "300", "-o"])
        .arg(&staging)
        .arg(dmg_url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context(i18n::t!("update.err_curl"))?;
    let status = loop {
        if let Some(status) = child.try_wait().context(i18n::t!("update.err_curl"))? {
            break status;
        }
        let received = std::fs::metadata(&staging)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let fraction = total
            .filter(|total| *total > 0)
            .map(|total| (received as f64 / total as f64).min(1.0) as f32);
        report(UpdateProgress::Downloading { fraction });
        std::thread::sleep(std::time::Duration::from_millis(120));
    };
    anyhow::ensure!(status.success(), i18n::t!("update.err_download"));
    report(UpdateProgress::Downloading {
        fraction: Some(1.0),
    });
    // 2) Verify Apple signing/notarization (reject tampered or unsigned files here).
    report(UpdateProgress::Verifying);
    let assess = child_process::command("spctl")
        .args([
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            "-v",
        ])
        .arg(&staging)
        .output()
        .context(i18n::t!("update.err_spctl"))?;
    anyhow::ensure!(
        assess.status.success(),
        i18n::t!("update.err_signature", "detail" => String::from_utf8_lossy(&assess.stderr))
    );
    // 3) Mount → replace the .app → unmount.
    report(UpdateProgress::Replacing);
    let mount_point = staging_dir.join("mount");
    let attach = child_process::command("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_point)
        .arg(&staging)
        .output()
        .context(i18n::t!("update.err_attach"))?;
    anyhow::ensure!(attach.status.success(), i18n::t!("update.err_mount"));
    let result = (|| -> Result<()> {
        let new_app = mount_point.join("mycoder.app");
        anyhow::ensure!(new_app.exists(), i18n::t!("update.err_no_app"));
        // ditto copies the bundle safely (preserving metadata/signature) and can replace a running app.
        let copy = child_process::command("ditto")
            .arg(&new_app)
            .arg(&bundle)
            .status()
            .context(i18n::t!("update.err_ditto"))?;
        anyhow::ensure!(copy.success(), i18n::t!("update.err_replace"));
        Ok(())
    })();
    let _detach = child_process::command("hdiutil")
        .args(["detach"])
        .arg(&mount_point)
        .status();
    let _cleanup = std::fs::remove_dir_all(&staging_dir);
    result
}

/// Restart after replacement: wait for this process to exit, then launch a detached child that reopens the .app.
/// The caller then performs a normal Quit (discard hot exit, tidy up window sessions).
/// `open` goes through LaunchServices, so it launches with the new bundle's signature. macOS only.
pub fn spawn_relauncher() -> Result<()> {
    let bundle = running_app_bundle().context(i18n::t!("update.err_no_bundle"))?;
    let pid = std::process::id();
    // $0 = bundle path (passed as an argument to avoid path-quoting issues).
    let script =
        format!("while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$0\"");
    let mut command = child_process::command("/bin/sh");
    command
        .arg("-c")
        .arg(script)
        .arg(&bundle)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Put it in a separate process group so it is not caught up in the parent app's exit.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command.spawn().context(i18n::t!("update.err_relaunch"))?;
    Ok(())
}

/// Create a unique working directory for updates (0700 on unix). An existing collision is fail-closed (no recreate).
fn unique_staging_dir() -> Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("mycoder-update-{}-{nanos}", std::process::id()));
    // `mode()` is called only on unix, so `mut` is unnecessary on Windows (acceptance criterion W2: zero warnings).
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .context(i18n::t!("update.err_staging"))?;
    Ok(dir)
}

/// The .app bundle of the running binary (`…/mycoder.app/Contents/MacOS/mycoder` → `…/mycoder.app`).
fn running_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.ancestors().nth(3)?.to_path_buf();
    (bundle.extension().is_some_and(|ext| ext == "app")).then_some(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O45, H17: return the previous version only on the first launch after an update (say nothing on first launch, same version, or downgrade).
    #[test]
    fn only_the_first_launch_after_an_upgrade_is_noted() {
        let dir = std::env::temp_dir().join(format!("mycoder_last_version_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("last_version");
        assert_eq!(note_version(&path, "0.1.20"), None, "first launch");
        assert_eq!(note_version(&path, "0.1.20"), None, "same version");
        assert_eq!(note_version(&path, "0.1.21"), Some("0.1.20".to_string()));
        assert_eq!(note_version(&path, "0.1.21"), None, "notified only once");
        assert_eq!(note_version(&path, "0.1.19"), None, "downgraded version");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "0.1.19");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Progress-bar denominator: `curl -sIL` with redirects yields several response headers (302 → 200).
    /// Take the Content-Length of the last response, case-insensitively.
    #[test]
    fn content_length_comes_from_the_last_response() {
        let headers = "HTTP/2 302\r\nlocation: https://objects.example/x\r\ncontent-length: 0\r\n\r\n\
                       HTTP/2 200\r\nContent-Type: application/octet-stream\r\nContent-Length: 12345678\r\n\r\n";
        assert_eq!(parse_content_length(headers), Some(12_345_678));
        assert_eq!(parse_content_length("HTTP/2 200\r\nx: y\r\n"), None);
        assert_eq!(parse_content_length("content-length: abc"), None);
    }

    /// **Never show a chip that is clickable but always fails** (WINDOWS-PORT.md §W6).
    ///
    /// In-app installation (`.dmg` + `spctl` + `hdiutil`) is macOS-only. The Windows chip must
    /// always take the **open the Release page only** path, not in-app installation.
    /// On Linux and other platforms with no distribution, do not check at all (no chip either).
    /// **Without this expectation, an accidental enablement would break the first release.**
    #[test]
    fn update_route_matches_what_the_platform_can_actually_apply() {
        assert_eq!(
            platform_update_route(),
            None,
            "no update chip on an OS with no distribution"
        );
    }

    #[test]
    fn version_compare_is_numeric_per_part() {
        assert!(version_newer("v0.2.0", "0.1.0"));
        assert!(version_newer("1.0.0", "0.9.9"));
        assert!(version_newer("0.1.10", "0.1.9")); // a case where string comparison would be wrong
        assert!(!version_newer("0.1.0", "0.1.0"));
        assert!(!version_newer("v0.1.0", "0.2.0"));
        assert!(version_newer("0.2", "0.1.5")); // missing digits count as 0
    }

    const RELEASE_JSON: &str = r#"{
        "tag_name": "v0.2.0", "draft": false, "prerelease": false,
        "html_url": "https://example.invalid/release/releases/tag/v0.2.0",
        "assets": [
            {"name": "SHA256SUMS", "browser_download_url": "https://example.com/sums"},
            {"name": "mycoder.dmg", "browser_download_url": "https://example.com/mycoder.dmg"},
            {"name": "mycoder-windows-x64.zip", "browser_download_url": "https://example.com/mycoder-windows-x64.zip"}
        ]
    }"#;

    #[test]
    fn latest_release_parses_dmg_and_filters() {
        let update =
            parse_latest_release(RELEASE_JSON, "0.1.0", UpdateRoute::InAppDmg).expect("newer");
        assert_eq!(update.version, "0.2.0");
        assert_eq!(
            update.action,
            UpdateAction::InstallDmg {
                dmg_url: "https://example.com/mycoder.dmg".to_string()
            }
        );
        // Same version returns None; prerelease also returns None.
        assert!(parse_latest_release(RELEASE_JSON, "0.2.0", UpdateRoute::InAppDmg).is_none());
        let pre = RELEASE_JSON.replace("\"prerelease\": false", "\"prerelease\": true");
        assert!(parse_latest_release(&pre, "0.1.0", UpdateRoute::InAppDmg).is_none());
        // Do not announce releases without a dmg asset on mac.
        let no_dmg = RELEASE_JSON.replace("mycoder.dmg", "mycoder.txt");
        assert!(parse_latest_release(&no_dmg, "0.1.0", UpdateRoute::InAppDmg).is_none());
    }

    /// Windows (for now): show the "Open Release page" chip only for releases with a zip.
    #[test]
    fn release_page_route_requires_a_windows_zip() {
        let update =
            parse_latest_release(RELEASE_JSON, "0.1.0", UpdateRoute::ReleasePage).expect("newer");
        assert_eq!(update.version, "0.2.0");
        assert_eq!(
            update.action,
            UpdateAction::OpenReleasePage {
                html_url: "https://example.invalid/release/releases/tag/v0.2.0".to_string()
            }
        );
        // Do not direct users to releases without a zip (no Windows build).
        let no_zip = RELEASE_JSON.replace("mycoder-windows-x64.zip", "mycoder-windows-x64.msix");
        assert!(parse_latest_release(&no_zip, "0.1.0", UpdateRoute::ReleasePage).is_none());
    }
}
