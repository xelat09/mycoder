//! Task worktree preparation: sparse/shared settings, includes, setup script and disk usage.

use crate::git::command::{git_fail_message, run_git};
use crate::task::worktree_setup_script;
use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};

/// `task_sparse` in the repo's `.mycoder/settings.json` (O20, A24): folders to check out into a new Task worktree
/// (relative to the root, cone). Empty/missing/unreadable = all. Entries containing `..` or starting with `-` are discarded.
pub fn repository_task_sparse_on(host: &dyn Host, root: &Path) -> Vec<String> {
    repository_folder_list_on(host, root, "task_sparse")
}

/// `task_shared` in the repo's `.mycoder/settings.json` (O20, A05): folders placed in a new Task worktree as links
/// to the same folders in the integration target (relative paths from the root). For things like `node_modules` / `.venv` that are
/// expensive to recreate and gitignored. Parsed like `task_sparse`; anything under `.git` is discarded.
pub fn repository_task_shared_on(host: &dyn Host, root: &Path) -> Vec<String> {
    repository_folder_list_on(host, root, "task_shared")
        .into_iter()
        .filter(|entry| entry.split('/').next() != Some(".git"))
        .collect()
}

/// List of folders under `key` in `.mycoder/settings.json` (relative to root, `/` separators). Empty/missing/unreadable
/// = empty. Entries containing `..` or starting with `-` are discarded.
fn repository_folder_list_on(host: &dyn Host, root: &Path, key: &str) -> Vec<String> {
    let Ok(content) = host.read_file(&root.join(".mycoder").join("settings.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&content.bytes) else {
        return Vec::new();
    };
    let Some(entries) = value.get(key).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(|entry| {
            entry
                .trim()
                .replace('\\', "/")
                .trim_matches('/')
                .to_string()
        })
        .filter(|entry| {
            !entry.is_empty()
                && !entry.starts_with('-')
                && !entry.split('/').any(|part| part == "..")
        })
        .collect()
}

/// On-disk size of a Task worktree (bytes, used for sorting in O22 cleanup). Called in the background.
/// With a POSIX shell, use `du -sk` (same remotely; block units approximate the space freed on deletion),
/// otherwise (local Windows) sum file lengths by walking. `None` if unreadable.
/// Even if `du` fails because of an unreadable folder, use the total if it was produced.
pub fn disk_usage_on(host: &dyn Host, root: &Path) -> Option<u64> {
    // A missing folder can't be measured. Keep the answer consistent across OSes (the local walker would return 0).
    if !host.metadata(root).is_ok_and(|metadata| metadata.is_dir) {
        return None;
    }
    if host.has_posix_shell() {
        let output = host
            .run_command(&host.shell_script("du -sk .", root))
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let kib: u64 = text
            .lines()
            .last()?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        return Some(kib * 1024);
    }
    Some(local_tree_size(root))
}

/// Sum of file lengths in a local folder (doesn't follow symlinks).
fn local_tree_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // DirEntry metadata doesn't follow links (don't count link targets twice).
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    total
}

/// Location of `.worktreeinclude` (at the integration target's root, same syntax as `.gitignore`) (O20, A05).
pub fn worktree_include_file(root: &Path) -> PathBuf {
    root.join(".worktreeinclude")
}

/// Limits on what `.worktreeinclude` brings in (file count and total bytes). Don't copy large things like `node_modules`
/// file by file (that's the job of the setup script's `pnpm install` or symlinks).
pub const WORKTREE_INCLUDE_MAX_FILES: usize = 500;
pub const WORKTREE_INCLUDE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Result of bringing in files via `.worktreeinclude`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorktreeIncludes {
    /// Files copied (relative to the integration target).
    pub copied: Vec<PathBuf>,
    /// Number skipped because they already existed in the new worktree (no overwrites).
    pub already_there: usize,
    /// Number skipped for exceeding the limits.
    pub over_limit: usize,
}

/// Copy untracked files listed in `.worktreeinclude` **and ignored by git** from the integration target `main`
/// into the new worktree `target` (same convention as Claude Code / Orca: bring things like `.env` that aren't committed
/// into Tasks). Tracked files are already present via checkout; untracked files that aren't ignored (work-in-progress
/// source) aren't brought in. Do nothing if `.worktreeinclude` is missing.
///
/// Let git itself decide matches (`git ls-files --others --ignored`) = negation (`!`) and directory syntax
/// work exactly as in `.gitignore`. Writes use a host that has reopened `target`
/// (an SSH host can't write outside the opened project).
pub fn copy_worktree_includes_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
) -> Result<WorktreeIncludes> {
    copy_worktree_includes_within_on(
        host,
        main,
        target,
        WORKTREE_INCLUDE_MAX_FILES,
        WORKTREE_INCLUDE_MAX_BYTES,
    )
}

fn copy_worktree_includes_within_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<WorktreeIncludes> {
    let include = worktree_include_file(main);
    if host.metadata(&include).is_err() {
        return Ok(WorktreeIncludes::default());
    }
    let list = |extra: &str| -> Result<Vec<PathBuf>> {
        let output = run_git(
            host,
            main,
            ["ls-files", "-z", "--others", "--ignored", extra],
        )?;
        anyhow::ensure!(
            output.success(),
            "git ls-files failed: {}",
            git_fail_message(&output)
        );
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| PathBuf::from(String::from_utf8_lossy(entry).into_owned()))
            .collect())
    };
    let wanted = list(&format!("--exclude-from={}", include.to_string_lossy()))?;
    if wanted.is_empty() {
        return Ok(WorktreeIncludes::default());
    }
    let ignored: std::collections::HashSet<PathBuf> =
        list("--exclude-standard")?.into_iter().collect();
    let mut files: Vec<PathBuf> = wanted
        .into_iter()
        .filter(|relative| ignored.contains(relative))
        .collect();
    files.sort();
    let target_host = host.host_for_project(target)?;
    let mut result = WorktreeIncludes::default();
    let mut total = 0u64;
    for relative in files {
        let source = main.join(&relative);
        let destination = target.join(&relative);
        if target_host.metadata(&destination).is_ok() {
            result.already_there += 1;
            continue;
        }
        let size = host.metadata(&source).map(|metadata| metadata.len)?;
        if result.copied.len() >= max_files || total + size > max_bytes {
            result.over_limit += 1;
            continue;
        }
        let content = host
            .read_file(&source)
            .with_context(|| format!("can't read: {}", source.display()))?;
        target_host
            .write_file(
                &destination,
                &content.bytes,
                host::WriteCondition::NotExists,
            )
            .with_context(|| format!("can't write: {}", destination.display()))?;
        total += size;
        result.copied.push(relative);
    }
    Ok(result)
}

/// Result of placing links for `task_shared`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SharedFolders {
    /// Folders linked (relative paths from the root).
    pub linked: Vec<String>,
    /// Folders not linked and why (absent from target, not gitignored there, already in Task, or no parent).
    pub skipped: Vec<(String, &'static str)>,
}

/// Header for the line added to `info/exclude` (don't write the same header twice).
const SHARED_EXCLUDE_HEADER: &str =
    "# mycoder: link to a folder placed in a Task by task_shared (git sees it as a file, so ignore it here)";

/// Place `task_shared` folders ([`repository_task_shared_on`]) in a new worktree `target` as links to the same folders
/// in the integration target `main` (O20, A05; Orca's `sharedDirectories`). Contents match the target, so
/// running `npm install` inside the Task also changes the target's.
///
/// Only place folders that exist in the target **and are gitignored there** (tracked folders arrive via checkout).
/// Don't place things already in the Task or lacking a parent folder (outside sparse). No overwrites.
///
/// git sees a link as a file, not a folder, so a `node_modules/` pattern won't ignore it and
/// it would be committed by `git add -A`. For links git doesn't ignore, add `/<folder>` to the shared `info/exclude`
/// to ignore them. Links that still aren't ignored (e.g., `.gitignore`'s `!` wins) are removed and
/// treated as an error = don't leave links git doesn't ignore. Even if some links couldn't be placed, finish checking
/// the placed ones before returning an error. Recheck links placed in a previous run (before a retry), too
/// (if they can't be ignored, just notify — don't delete them).
///
/// Commands and links inside the Task use a host that reopened the Task; `info/exclude` (inside the target's `.git`)
/// uses the target's host (an SSH host can't have a cwd or write target outside the opened project).
pub fn link_shared_folders_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
) -> Result<SharedFolders> {
    let entries = repository_task_shared_on(host, main);
    let mut result = SharedFolders::default();
    if entries.is_empty() {
        return Ok(result);
    }
    let target_host = host.host_for_project(target)?;
    let target_host = target_host.as_ref();
    let mut failures = Vec::new();
    let mut earlier = Vec::new();
    for entry in entries {
        let source = main.join(&entry);
        let destination = target.join(&entry);
        if !host.metadata(&source).is_ok_and(|metadata| metadata.is_dir) {
            result
                .skipped
                .push((entry, "no folder in the integration target"));
            continue;
        }
        match git_ignores_on(host, main, &entry) {
            Ok(true) => {}
            Ok(false) => {
                result.skipped.push((
                    entry,
                    "not gitignored in the target (tracked things arrive via checkout)",
                ));
                continue;
            }
            Err(error) => {
                eprintln!("task_shared: {entry}: {error:#}");
                result.skipped.push((
                    entry,
                    "can't tell whether git ignores it (e.g., inside a submodule)",
                ));
                continue;
            }
        }
        // Check existence without following the link (an SSH host's metadata follows links and reports a link pointing outside the Task
        // as "missing" = a retry would try to place it again).
        if let Some(existing) = entry_without_following(target_host, &destination) {
            if existing.is_symlink {
                earlier.push(entry.clone());
            }
            result.skipped.push((entry, "already in the Task"));
            continue;
        }
        let has_parent = destination.parent().is_some_and(|parent| {
            target_host
                .metadata(parent)
                .is_ok_and(|metadata| metadata.is_dir)
        });
        if !has_parent {
            result
                .skipped
                .push((entry, "no parent folder in the Task (outside task_sparse)"));
            continue;
        }
        match create_folder_link_on(target_host, &source, &destination) {
            Ok(()) => result.linked.push(entry),
            Err(error) => failures.push(format!("{error:#}")),
        }
    }
    let seen_by_git = |entry: &String| !git_ignores_on(target_host, target, entry).unwrap_or(false);
    let unignored: Vec<String> = result
        .linked
        .iter()
        .chain(&earlier)
        .filter(|entry| seen_by_git(entry))
        .cloned()
        .collect();
    if !unignored.is_empty() {
        let excluded = exclude_locally_on(host, main, &unignored);
        let reason = match &excluded {
            Err(error) => format!("can't write info/exclude: {error:#}"),
            Ok(()) => "not ignored (e.g., `.gitignore`'s `!` wins)".to_string(),
        };
        let (placed_now, from_before): (Vec<String>, Vec<String>) = unignored
            .into_iter()
            .filter(|entry| excluded.is_err() || seen_by_git(entry))
            .partition(|entry| result.linked.contains(entry));
        for entry in &placed_now {
            if let Err(error) = remove_folder_link_on(target_host, &target.join(entry)) {
                failures.push(format!("{error:#}"));
            }
        }
        result.linked.retain(|entry| !placed_now.contains(entry));
        if !placed_now.is_empty() {
            failures.push(format!(
                "task_shared: didn't place links because git doesn't ignore them (to avoid committing): {} ({reason})",
                placed_now.join(", ")
            ));
        }
        if !from_before.is_empty() {
            failures.push(format!(
                "task_shared: git doesn't ignore links placed earlier. To avoid committing them, delete them or add to .gitignore: {} ({reason})",
                from_before.join(", ")
            ));
        }
    }
    if failures.is_empty() {
        Ok(result)
    } else {
        Err(anyhow::anyhow!(failures.join("\n")))
    }
}

/// Find `path`'s entry in its parent's listing without following links (`None` if absent).
fn entry_without_following(host: &dyn Host, path: &Path) -> Option<host::HostEntry> {
    let name = path.file_name()?.to_string_lossy();
    host.read_dir(path.parent()?)
        .ok()?
        .into_iter()
        .find(|entry| entry.name == name)
}

/// Whether git in `dir` ignores `entry` (a path relative to `dir`) (`git check-ignore`).
fn git_ignores_on(host: &dyn Host, dir: &Path, entry: &str) -> Result<bool> {
    let output = run_git(host, dir, ["check-ignore", "-q", "--", entry])?;
    match output.status_code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => anyhow::bail!("git check-ignore failed: {}", git_fail_message(&output)),
    }
}

/// Add `/<entry>` to the integration target `main`'s shared `info/exclude` (same file from linked worktrees)
/// (only missing lines, header once). A local-only ignore that isn't committed (`.gitignore` is unchanged).
/// Written on `main`'s host (`info/exclude` lives in the target's `.git`).
fn exclude_locally_on(host: &dyn Host, main: &Path, entries: &[String]) -> Result<()> {
    // `--path-format` requires git 2.31; older git returns a relative `.git`, so resolve from `main`.
    let absolute = run_git(
        host,
        main,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let output = if absolute.success() {
        absolute
    } else {
        run_git(host, main, ["rev-parse", "--git-common-dir"])?
    };
    anyhow::ensure!(
        output.success(),
        "git rev-parse failed: {}",
        git_fail_message(&output)
    );
    let common = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let common = if common.is_absolute() {
        common
    } else {
        main.join(common)
    };
    let exclude = common.join("info").join("exclude");
    let existing = if host.metadata(&exclude).is_ok() {
        Some(host.read_file(&exclude)?)
    } else {
        None
    };
    let mut text = existing
        .as_ref()
        .map(|content| String::from_utf8_lossy(&content.bytes).into_owned())
        .unwrap_or_default();
    let present: std::collections::HashSet<String> =
        text.lines().map(|line| line.trim().to_string()).collect();
    let missing: Vec<String> = entries
        .iter()
        .map(|entry| format!("/{entry}"))
        .filter(|line| !present.contains(line))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !present.contains(SHARED_EXCLUDE_HEADER) {
        text.push_str(SHARED_EXCLUDE_HEADER);
        text.push('\n');
    }
    for line in missing {
        text.push_str(&line);
        text.push('\n');
    }
    let condition = match existing {
        Some(content) => host::WriteCondition::Matches(content.revision),
        None => host::WriteCondition::NotExists,
    };
    host.write_file(&exclude, text.as_bytes(), condition)?;
    Ok(())
}

/// Place a symlink at `destination` pointing to `source` (a folder)
/// (requires Developer Mode or admin privileges; if unavailable, return an error).
fn create_folder_link_on(host: &dyn Host, source: &Path, destination: &Path) -> Result<()> {
    let _ = host;
    symlink_folder(source, destination)
        .with_context(|| format!("can't place the link: {}", destination.display()))
}

fn symlink_folder(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, destination)
}

/// Remove a link placed by [`create_folder_link_on`] (link only; never touch the target's contents).
fn remove_folder_link_on(host: &dyn Host, link: &Path) -> Result<()> {
    let _ = host;
    std::fs::remove_file(link).with_context(|| format!("can't remove the link: {}", link.display()))
}

/// Make a freshly created Task worktree usable: `task_shared` links → `.worktreeinclude` copies →
/// setup script (the script can assume links and copied files; `run_setup = false` skips it).
/// Even if linking or copying fails, still run setup and return all failures together (recorded as failed in the ledger). Files skipped
/// due to limits and links not placed aren't failures (they go to stderr). Retrying a failed setup calls the same function (existing
/// things aren't copied or re-placed).
pub fn prepare_task_worktree_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
    branch: &str,
    run_setup: bool,
) -> Result<()> {
    // Place links first (so `.worktreeinclude` doesn't copy files into the link one by one).
    let shared = link_shared_folders_on(host, main, target);
    if let Ok(shared) = &shared {
        for (entry, reason) in &shared.skipped {
            eprintln!(
                "task_shared: didn't place {entry} ({reason}): {}",
                target.display()
            );
        }
    }
    let includes = copy_worktree_includes_on(host, main, target);
    if let Ok(includes) = &includes {
        if includes.over_limit > 0 {
            eprintln!(
                ".worktreeinclude: skipped {} files over the limit ({WORKTREE_INCLUDE_MAX_FILES} files, {} MiB): {}",
                WORKTREE_INCLUDE_MAX_BYTES / (1024 * 1024),
                includes.over_limit,
                target.display()
            );
        }
    }
    let setup = if run_setup {
        run_task_setup_on(host, main, target, branch)
    } else {
        Ok(())
    };
    let failures: Vec<String> = [
        shared.err().map(|error| format!("{error:#}")),
        includes
            .err()
            .map(|error| format!("couldn't bring in .worktreeinclude files: {error:#}")),
        setup.err().map(|error| format!("{error:#}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(failures.join("\n")))
    }
}

/// Run the setup script (§6.2) once with the new worktree as cwd. Do nothing if it's missing. Uses a host that reopened the new worktree
/// (an SSH host can't use a cwd outside the opened project).
pub fn run_task_setup_on(host: &dyn Host, main: &Path, target: &Path, branch: &str) -> Result<()> {
    let script = worktree_setup_script(main);
    if host.metadata(&script).is_err() {
        return Ok(());
    }
    let target_host = host.host_for_project(target)?;
    anyhow::ensure!(
        target_host.has_posix_shell(),
        "worktree-setup.sh requires a POSIX shell"
    );
    let spec = host::CommandSpec::new("sh", target)
        .args([script.to_string_lossy().into_owned()])
        .envs([
            ("MYCODER_MAIN_ROOT", main.to_string_lossy().into_owned()),
            ("MYCODER_TASK_ROOT", target.to_string_lossy().into_owned()),
            ("MYCODER_TASK_BRANCH", branch.to_string()),
        ]);
    let output = target_host.run_command(&spec)?;
    anyhow::ensure!(
        output.success(),
        "setup script failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(test)]
mod tests;
