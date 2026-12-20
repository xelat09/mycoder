//! Local filesystem operations used by the explorer (create, copy, rename, trash, open).

use anyhow::{Context as _, Result};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

// ── Tree file operations (M10, local only; remote version comes with M13's Host extensions) ──

/// Create an empty file (error if it exists = don't overwrite).
pub fn create_file_local(path: &Path) -> Result<()> {
    anyhow::ensure!(!path.exists(), "already exists: {}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("can't create the parent folder: {}", parent.display()))?;
    }
    std::fs::write(path, b"").with_context(|| format!("creation failed: {}", path.display()))
}

/// Create a folder (error if it exists).
pub fn create_dir_local(path: &Path) -> Result<()> {
    anyhow::ensure!(!path.exists(), "already exists: {}", path.display());
    std::fs::create_dir_all(path).with_context(|| format!("creation failed: {}", path.display()))
}

/// Rename / move (error if the destination exists = don't overwrite).
pub fn rename_local(from: &Path, to: &Path) -> Result<()> {
    anyhow::ensure!(!to.exists(), "destination already exists: {}", to.display());
    std::fs::rename(from, to)
        .with_context(|| format!("rename failed: {} → {}", from.display(), to.display()))
}

/// Copy from an external source (e.g., Finder drag-and-drop) into `target_dir` (recursively for files/folders;
/// error if the same name exists = don't overwrite). Don't move the source (copy, not move = safe side).
pub fn copy_into_local(source: &Path, target_dir: &Path) -> Result<PathBuf> {
    let name = source
        .file_name()
        .with_context(|| format!("can't get the name: {}", source.display()))?;
    let destination = target_dir.join(name);
    anyhow::ensure!(
        !destination.exists(),
        "already exists: {}",
        destination.display()
    );
    if source.is_dir() {
        copy_dir_recursive(source, &destination)?;
    } else {
        std::fs::copy(source, &destination)
            .with_context(|| format!("copy failed: {}", source.display()))?;
    }
    Ok(destination)
}

/// Duplicate. `name.ext` → `name copy.ext` (then `name copy 2.ext`, … on collisions). Folders are copied recursively.
pub fn duplicate_local(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("no parent folder")?;
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or("copy");
    let extension = path.extension().and_then(OsStr::to_str);
    let mut candidate = None;
    for index in 0..100 {
        let name = match (index, extension) {
            (0, Some(ext)) => format!("{stem} copy.{ext}"),
            (0, None) => format!("{stem} copy"),
            (n, Some(ext)) => format!("{stem} copy {}.{ext}", n + 1),
            (n, None) => format!("{stem} copy {}", n + 1),
        };
        let target = parent.join(name);
        if !target.exists() {
            candidate = Some(target);
            break;
        }
    }
    let target = candidate.context("can't choose a duplicate name (too many copies)")?;
    if path.is_dir() {
        copy_dir_recursive(path, &target)?;
    } else {
        std::fs::copy(path, &target)
            .with_context(|| format!("duplication failed: {}", path.display()))?;
    }
    Ok(target)
}

fn copy_dir_recursive(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Move to the OS Trash (macOS: `/usr/bin/trash`, otherwise via Finder). Never permanently delete.
pub fn trash_local(path: &Path) -> Result<()> {
    move_to_trash_local(path).map(|_location| ())
}

/// Like [`trash_local`], move to Trash and return the **location inside the Trash** (for ⌘Z restore, H30).
///
/// Since macOS 15, `/usr/bin/trash` calls `NSFileManager trashItemAtURL:resultingItemURL:` and,
/// `-v`, writes `# Moved "<original>" to "<in trash>"` to stdout (when names collide,
/// Trash renames the item, so the location must be read from the output). Via Finder (older macOS),
/// read it from the item returned by `delete`. If neither can be read, `None` (in Trash but can't restore).
pub fn move_to_trash_local(path: &Path) -> Result<Option<PathBuf>> {
    anyhow::ensure!(
        path.symlink_metadata().is_ok(),
        "doesn't exist: {}",
        path.display()
    );
    if Path::new("/usr/bin/trash").exists() {
        let output = child_process::command("/usr/bin/trash")
            .arg("-v")
            .arg(path)
            .output()
            .context("failed to launch the trash command")?;
        anyhow::ensure!(output.status.success(), "trash failed: {}", path.display());
        let printed = String::from_utf8_lossy(&output.stdout);
        return Ok(parse_trash_destination(&printed, path)
            .filter(|location| location.symlink_metadata().is_ok()));
    }
    // Fallback: ask Finder (AppleScript). Print the path of the returned item (in Trash).
    // Even if extracting the path fails, treat the move to Trash as a success (wrapped in `try`).
    let quoted = path
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let output = child_process::command("/usr/bin/osascript")
        .args([
            "-e",
            &format!(
                "tell application \"Finder\" to set trashedItem to delete POSIX file \"{quoted}\""
            ),
            "-e",
            "try",
            "-e",
            "return POSIX path of (trashedItem as alias)",
            "-e",
            "on error",
            "-e",
            "return \"\"",
            "-e",
            "end try",
        ])
        .output()
        .context("failed to launch osascript")?;
    anyhow::ensure!(
        output.status.success(),
        "failed to move to Trash via Finder: {}",
        path.display()
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    let location = printed.trim().trim_end_matches('/');
    Ok((!location.is_empty())
        .then(|| PathBuf::from(location))
        .filter(|location| location.symlink_metadata().is_ok()))
}

/// `/usr/bin/trash -v` output. Format: `# Moved "<original>" to "<destination>"`
/// (quotes aren't escaped). Since the original path is known, cut everything after it.
fn parse_trash_destination(printed: &str, original: &Path) -> Option<PathBuf> {
    let prefix = format!("# Moved \"{}\" to \"", original.display());
    printed.lines().find_map(|line| {
        let destination = match line.strip_prefix(prefix.as_str()) {
            Some(rest) => rest.strip_suffix('"')?,
            // If the spelling changed (e.g., normalization), split at the last `" to "`.
            None => line
                .strip_prefix("# Moved \"")?
                .rsplit_once("\" to \"")?
                .1
                .strip_suffix('"')?,
        };
        (!destination.is_empty()).then(|| PathBuf::from(destination))
    })
}

/// Reveal in Finder (open the parent folder and select the item). macOS `open -R`.
/// Reveal a path in the system's file manager (fire-and-forget UI action; Linux-only build).
pub fn reveal_in_finder_local(path: &Path) -> Result<()> {
    anyhow::ensure!(path.exists(), "doesn't exist: {}", path.display());
    let status = child_process::command("xdg-open")
        .arg(path)
        .status()
        .context("failed to launch the file manager")?;
    anyhow::ensure!(status.success(), "reveal failed: {}", path.display());
    Ok(())
}

/// Open with the OS's default app (file = associated app / folder = file manager). Linux-only build.
pub fn open_with_default_app_local(path: &Path) -> Result<()> {
    anyhow::ensure!(path.exists(), "doesn't exist: {}", path.display());
    let status = child_process::command("xdg-open")
        .arg(path)
        .status()
        .context("failed to launch xdg-open")?;
    anyhow::ensure!(
        status.success(),
        "failed to open with the default app: {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
