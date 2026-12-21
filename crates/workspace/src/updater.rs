//! updater — the "first launch after an update" notice (M13, O45/H17).
//!
//! mycoder has no distribution or packaging, so there is nothing to download,
//! verify or install. All this module does is record the version that last ran
//! in the state folder and tell the UI when the current build is newer than
//! that record, so it can show a one-time "What's new" toast.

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

    #[test]
    fn version_compare_is_numeric_per_part() {
        assert!(version_newer("v0.2.0", "0.1.0"));
        assert!(version_newer("1.0.0", "0.9.9"));
        assert!(version_newer("0.1.10", "0.1.9")); // a case where string comparison would be wrong
        assert!(!version_newer("0.1.0", "0.1.0"));
        assert!(!version_newer("v0.1.0", "0.2.0"));
        assert!(version_newer("0.2", "0.1.5")); // missing digits count as 0
    }
}
