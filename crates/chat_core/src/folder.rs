//! folder — naming and lifetime of **chat folders** (`docs/CHAT.md` §2).
//!
//! Artifacts belong to the user, so place them as ordinary files where Finder can find them:
//! `<Documents>/mycoder/<YYYY-MM-DD first words of the first message>/artifacts/<artifact>`.
//!
//! Three rules:
//!
//! 1. **Never rename after creation.** Claude Code looks up sessions by the cwd path string, so
//!    following a thread rename would make `session/load` unable to find the previous conversation. So
//!    decide from the head of the first message instead of waiting for LLM auto-naming (decided after one turn).
//! 2. **Create on the first send.** A cwd is needed when the session starts, not merely on open.
//! 3. **Do not leave empty folders.** Most chats end after just a conversation, so keeping them would fill
//!    Documents with empty folders. On resume, recreate at the same path if missing (the same path string lets `session/load` work).

use crate::date::Date;
use std::path::{Path, PathBuf};

/// Subfolder for artifacts. Only files inside count as artifacts (`docs/CHAT.md` §2.3).
///
/// The folder root also holds non-artifacts (conversation exports, scratch files), so putting
/// artifacts there would force guessing by extension. This also limits what may be served through the display sandbox
/// to this folder.
pub const ARTIFACTS_DIR: &str = "artifacts";

/// Number of characters from the first message used in the folder name.
const HEAD_CHARS: usize = 24;

/// Documents folder (XDG conventions are handled by the `paths` crate).
pub fn documents_dir() -> Option<PathBuf> {
    paths::documents_dir(None)
}

/// Parent directory holding chat folders. Uses `chat.directory` if set (expanding `~/`),
/// otherwise `<Documents>/mycoder`.
///
/// If `<Documents>/mycoder` is already a git repository, fall back to `<Documents>/mycoder chats` —
/// do not scatter chat folders into the worktree of a mycoder clone kept in Documents.
pub fn chats_root(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(configured) = configured.map(str::trim).filter(|value| !value.is_empty()) {
        return Some(expand_home(configured));
    }
    let documents = documents_dir()?;
    let root = documents.join("mycoder");
    if root.join(".git").exists() {
        return Some(documents.join("mycoder chats"));
    }
    Some(root)
}

fn expand_home(path: &str) -> PathBuf {
    let rest = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"));
    match (rest, paths::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if path == "~" => paths::home_dir().unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

/// Folder name = `YYYY-MM-DD <first 24 characters of the first message>`. Decided without calling an LLM.
///
/// Use a name creatable on any OS (the Documents folder may be synced and visible from another OS):
/// replace `/ \ : * ? " < > |` and control characters with spaces, collapse runs of whitespace, and trim trailing spaces and periods
/// (Windows silently strips them, so what looks like the same name becomes a different one).
/// The name always starts with a date, so it cannot clash with Windows reserved names (`CON`, etc.).
/// If no usable characters remain, use the time `HHMM`.
pub fn folder_name(date: Date, hour: u32, minute: u32, first_message: &str) -> String {
    let first_line = first_message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned: String = first_line
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            character if character.is_control() => ' ',
            character => character,
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let head: String = collapsed.chars().take(HEAD_CHARS).collect();
    let head = head.trim_end_matches([' ', '.']).trim_start_matches('.');
    if head.is_empty() {
        format!("{date} {hour:02}{minute:02}")
    } else {
        format!("{date} {head}")
    }
}

/// Create and return `root/name`. If it already exists, append ` 2`, ` 3`, …
///
/// Decide "create if missing" from the result of `create_dir` (checking existence first would let two
/// chats opened simultaneously grab the same folder).
pub fn reserve(root: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    for attempt in 1..=999 {
        let candidate = if attempt == 1 {
            root.join(name)
        } else {
            root.join(format!("{name} {attempt}"))
        };
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("too many folders with the same name: {name}"),
    ))
}

/// For resume: if the previous folder is gone (cleaned up as empty), recreate it **at the same path**.
pub fn ensure(chat_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(chat_dir)
}

pub fn artifacts_dir(chat_dir: &Path) -> PathBuf {
    chat_dir.join(ARTIFACTS_DIR)
}

/// If `path` is inside some chat's `artifacts/`, return that `artifacts/` folder
/// (`<root>/<chat folder>/artifacts/…`). Used as the serving root by the display sandbox.
pub fn artifacts_root_of(chats_root: &Path, path: &Path) -> Option<PathBuf> {
    let mut components = path.strip_prefix(chats_root).ok()?.components();
    let chat_folder = components.next()?;
    let artifacts = components.next()?;
    // Must be a file inside `artifacts/`, not `artifacts/` itself.
    components.next()?;
    (artifacts.as_os_str() == ARTIFACTS_DIR)
        .then(|| chats_root.join(chat_folder).join(ARTIFACTS_DIR))
}

/// Delete an empty chat folder. Returns `true` if deleted.
///
/// "Empty" = `artifacts/` is empty or absent and there are no other files. Do not count
/// `.DS_Store` (created merely by looking in Finder) or a marked `AGENTS.md` written by an
/// **older** mycoder ([`crate::preset::is_managed_agents_md`]; current Chat writes nothing into
/// the folder, but folders from older versions may still carry one). **If even one file
/// remains, do nothing** (do not create a path here to delete a user's artifacts.
/// `remove_dir` fails on a non-empty directory, so a mistaken judgment still will not delete anything).
pub fn remove_if_empty(chat_dir: &Path) -> bool {
    let artifacts = artifacts_dir(chat_dir);
    if artifacts.is_dir() && !remove_dir_ignoring_litter(&artifacts) {
        return false;
    }
    remove_dir_ignoring_litter(chat_dir)
}

/// Whether a name directly in a chat folder is "not counted as content": `.DS_Store` and a marked
/// `AGENTS.md` from an **older** mycoder (legacy; current Chat writes no `AGENTS.md`). A
/// human-written `AGENTS.md` (unmarked) counts as content.
pub fn is_litter(chat_dir: &Path, name: &std::ffi::OsStr) -> bool {
    if name == std::ffi::OsStr::new(".DS_Store") {
        return true;
    }
    name == std::ffi::OsStr::new(crate::preset::AGENTS_FILE)
        && crate::preset::is_managed_agents_md(&chat_dir.join(name))
}

/// Lexically normalized copy of `path`: `.` components dropped, `..` resolved against the
/// components before it (beyond the root they are ignored). No filesystem access.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() && normalized.as_os_str().is_empty() {
                    normalized.push("..");
                }
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

/// True when `path` is `base` itself or lies lexically inside `base`.
///
/// Both paths are normalized lexically (`.` / `..` collapsed; no symlink or filesystem
/// resolution). The Chat guard uses this to reject a chat root inside the active project.
pub fn is_within(path: &Path, base: &Path) -> bool {
    lexical_normalize(path).starts_with(lexical_normalize(base))
}

/// True when `path` itself or any ancestor holds a `.git` entry — a directory in a normal clone,
/// a file in a linked worktree, either way a repository boundary (covers submodules too).
///
/// Pure filesystem walk (no subprocess). The Chat guard uses this to keep chat folders out of
/// any repository tree.
pub fn in_git_worktree(path: &Path) -> bool {
    lexical_normalize(path)
        .ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
}

fn remove_dir_ignoring_litter(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut count = 0usize;
    let mut litter = Vec::new();
    for entry in entries.flatten() {
        count += 1;
        let name = entry.file_name();
        if is_litter(dir, &name) {
            litter.push(name);
        }
    }
    if count > litter.len() {
        return false;
    }
    for name in litter {
        if std::fs::remove_file(dir.join(name)).is_err() {
            return false;
        }
    }
    std::fs::remove_dir(dir).is_ok()
}

/// This chat's artifacts (files directly under `artifacts/`), newest first.
pub fn list_artifacts(chat_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(artifacts_dir(chat_dir)) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            metadata.is_file().then(|| {
                (
                    metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                    entry.path(),
                )
            })
        })
        .collect();
    files.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    files.into_iter().map(|(_, path)| path).collect()
}

/// Whether mycoder can preview the format in place (self-contained HTML and Markdown).
pub fn is_previewable(path: &Path) -> bool {
    preview_kind(path).is_some()
}

/// Preview kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Html,
    Markdown,
}

pub fn preview_kind(path: &Path) -> Option<PreviewKind> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => Some(PreviewKind::Html),
        "md" | "markdown" => Some(PreviewKind::Markdown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Date = Date {
        year: 2026,
        month: 9,
        day: 18,
    };

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mycoder_chat_folder_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temporary directory");
        dir
    }

    #[test]
    fn the_name_is_the_date_and_the_head_of_the_first_message() {
        assert_eq!(
            folder_name(
                DAY,
                14,
                32,
                "Build a pomodoro timer. Work 25 minutes, break 5 minutes"
            ),
            "2026-09-18 Build a pomodoro timer"
        );
        // Skip leading blank lines; ignore everything after the second line.
        assert_eq!(
            folder_name(DAY, 14, 32, "\n\n  LP copy draft  \n5 needed"),
            "2026-09-18 LP copy draft"
        );
    }

    #[test]
    fn characters_no_filesystem_accepts_are_dropped() {
        assert_eq!(
            folder_name(DAY, 9, 5, r#"a/b\c:d*e?f"g<h>i|j"#),
            "2026-09-18 a b c d e f g h i j"
        );
        // Control characters and tabs count as whitespace and runs collapse to one.
        assert_eq!(folder_name(DAY, 9, 5, "a\t\u{7}  b"), "2026-09-18 a b");
    }

    /// Windows silently strips trailing spaces and periods, so a name meant to be the same becomes different; trim them first.
    #[test]
    fn trailing_dots_and_spaces_are_trimmed() {
        assert_eq!(folder_name(DAY, 9, 5, "well... "), "2026-09-18 well");
        assert_eq!(folder_name(DAY, 9, 5, "..hidden"), "2026-09-18 hidden");
    }

    #[test]
    fn a_message_with_nothing_usable_falls_back_to_the_time() {
        assert_eq!(folder_name(DAY, 9, 5, "???"), "2026-09-18 0905");
        assert_eq!(folder_name(DAY, 23, 40, ""), "2026-09-18 2340");
    }

    #[test]
    fn reserving_the_same_name_twice_numbers_the_second() {
        let root = scratch("reserve");
        let first = reserve(&root, "2026-09-18 Timer").expect("first");
        let second = reserve(&root, "2026-09-18 Timer").expect("second");
        assert_eq!(first, root.join("2026-09-18 Timer"));
        assert_eq!(second, root.join("2026-09-18 Timer 2"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Containment for the Chat guard is lexical: `.` and `..` collapse before comparing, so a
    /// path cannot smuggle itself out of (or into) the project via spelling.
    #[test]
    fn lexical_containment_handles_dot_and_dotdot() {
        assert!(is_within(Path::new("/repo/chats"), Path::new("/repo")));
        assert!(is_within(Path::new("/repo"), Path::new("/repo")));
        assert!(!is_within(Path::new("/repository"), Path::new("/repo")));
        assert!(is_within(
            Path::new("/repo/sub/../chats"),
            Path::new("/repo")
        ));
        assert!(is_within(
            Path::new("/repo/./chats/x"),
            Path::new("/repo/.")
        ));
        assert!(!is_within(
            Path::new("/repo/../../elsewhere"),
            Path::new("/repo")
        ));
    }

    /// The guard walks ancestors for `.git` — a directory in a normal clone, a file in a linked
    /// worktree — and stops at the boundary; a sibling outside the repository is not affected.
    #[test]
    fn a_path_under_a_git_ancestor_is_detected() {
        let root = scratch("git_walk");
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repository");
        let nested = repo.join("deep").join("deeper");
        std::fs::create_dir_all(&nested).expect("nested");
        assert!(in_git_worktree(&nested));
        assert!(in_git_worktree(&repo));
        let outside = root.join("outside").join("chats");
        std::fs::create_dir_all(&outside).expect("outside");
        assert!(!in_git_worktree(&outside));

        // A linked worktree marks the boundary with a `.git` file, not a directory.
        let worktree = root.join("worktree");
        std::fs::create_dir_all(&worktree).expect("worktree");
        std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").expect("git file");
        assert!(in_git_worktree(&worktree.join("src")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_empty_chat_folder_is_removed_but_one_with_files_is_kept() {
        let root = scratch("empty");
        let talk_only = reserve(&root, "talk").expect("created");
        std::fs::create_dir_all(artifacts_dir(&talk_only)).expect("artifacts");
        // Traces left by looking in Finder do not count as content.
        std::fs::write(talk_only.join(".DS_Store"), b"x").expect("litter");
        assert!(remove_if_empty(&talk_only));
        assert!(!talk_only.exists());

        let with_artifact = reserve(&root, "made").expect("created");
        std::fs::create_dir_all(artifacts_dir(&with_artifact)).expect("artifacts");
        std::fs::write(artifacts_dir(&with_artifact).join("timer.html"), b"<p>").expect("artifact");
        assert!(!remove_if_empty(&with_artifact));
        assert!(artifacts_dir(&with_artifact).join("timer.html").exists());

        // Keep the folder even if it has a non-artifact file at the root (a conversation export).
        let exported = reserve(&root, "exported").expect("created");
        std::fs::write(exported.join("chat.md"), b"# log").expect("export");
        assert!(!remove_if_empty(&exported));
        assert!(exported.join("chat.md").exists());

        // Treat a folder with only a marked AGENTS.md as empty (legacy etiquette file written by
        // an older mycoder, so old conversation-only chats do not leave folders behind).
        let managed = reserve(&root, "managed").expect("created");
        std::fs::write(
            managed.join(crate::preset::AGENTS_FILE),
            format!("{}\nrules\n", crate::preset::AGENTS_MD_MARKER),
        )
        .expect("AGENTS.md");
        assert!(remove_if_empty(&managed));
        assert!(!managed.exists());

        // An unmarked AGENTS.md (placed by a human) counts as content and is kept.
        let theirs = reserve(&root, "theirs").expect("created");
        std::fs::write(theirs.join(crate::preset::AGENTS_FILE), "# my rules\n").expect("AGENTS.md");
        assert!(!remove_if_empty(&theirs));
        assert!(theirs.join(crate::preset::AGENTS_FILE).exists());

        // Keep a folder with both an artifact and an AGENTS.md (cleanup does not delete AGENTS.md).
        let both = reserve(&root, "both").expect("created");
        std::fs::create_dir_all(artifacts_dir(&both)).expect("artifacts");
        std::fs::write(artifacts_dir(&both).join("timer.html"), b"<p>").expect("artifact");
        std::fs::write(
            both.join(crate::preset::AGENTS_FILE),
            format!("{}\nrules\n", crate::preset::AGENTS_MD_MARKER),
        )
        .expect("AGENTS.md");
        assert!(!remove_if_empty(&both));
        assert!(both.join(crate::preset::AGENTS_FILE).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn artifacts_are_listed_newest_first_and_skip_hidden_files() {
        let root = scratch("list");
        let chat = reserve(&root, "chat").expect("created");
        let artifacts = artifacts_dir(&chat);
        std::fs::create_dir_all(&artifacts).expect("artifacts");
        std::fs::write(artifacts.join("a.html"), b"a").expect("a");
        std::fs::write(artifacts.join(".DS_Store"), b"x").expect("litter");
        std::fs::create_dir_all(artifacts.join("sub")).expect("sub");
        let listed = list_artifacts(&chat);
        assert_eq!(listed, vec![artifacts.join("a.html")]);
        assert!(list_artifacts(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_path_knows_which_chats_artifacts_it_belongs_to() {
        let root = Path::new("/docs/mycoder");
        assert_eq!(
            artifacts_root_of(
                root,
                Path::new("/docs/mycoder/2026-09-18 Timer/artifacts/a.html")
            ),
            Some(PathBuf::from("/docs/mycoder/2026-09-18 Timer/artifacts"))
        );
        // Exclude files at the folder root (conversation exports), `artifacts/` itself, and paths outside the store.
        for path in [
            "/docs/mycoder/2026-09-18 Timer/chat.md",
            "/docs/mycoder/2026-09-18 Timer/artifacts",
            "/docs/mycoder/artifacts/a.html",
            "/work/site/artifacts/a.html",
        ] {
            assert_eq!(artifacts_root_of(root, Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn only_standalone_html_and_markdown_preview() {
        assert_eq!(
            preview_kind(Path::new("/x/Timer.HTML")),
            Some(PreviewKind::Html)
        );
        assert_eq!(
            preview_kind(Path::new("notes.md")),
            Some(PreviewKind::Markdown)
        );
        assert_eq!(preview_kind(Path::new("app.tsx")), None);
        assert_eq!(preview_kind(Path::new("Makefile")), None);
    }

    #[test]
    fn a_configured_directory_wins_and_expands_the_home() {
        assert_eq!(
            chats_root(Some("/mnt/chats")),
            Some(PathBuf::from("/mnt/chats"))
        );
        if let Some(home) = paths::home_dir() {
            assert_eq!(chats_root(Some("~/Chats")), Some(home.join("Chats")));
        }
    }
}
