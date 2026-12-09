//! policy — decisions on permission requests (`docs/CHAT.md` §3.2).
//!
//! The principle is "**handing over a file means saying it is OK to touch it**". As a table:
//!
//! | Target | Read | Write |
//! |---|---|---|
//! | Chat folder | Allow | Allow |
//! | Attached file / folder | Allow | Confirm first time only (then allowed in that chat) |
//! | Everything else | Confirm | **Deny** |
//! | Web search and fetch | Allow | — |
//! | Command execution | Confirm every time | Confirm every time |
//!
//! Chat replaces the system prompt, but **a prompt is not a defense**. Even if text read from the web says
//! "rewrite ~/.ssh", damage is limited to the chat folder and files the user handed over, provided the
//! writable locations are closed off here. cwd is a working directory, not isolation, so the decision belongs
//! to mycoder (here) and does not rely on the agent's configuration.
//!
//! Commands can read and write anywhere and cannot be constrained by this table, so ask every time
//! (no "allow from now on" either). As with editor threads, the defense is the user looking at the content and
//! allowing it (DECISIONS 2026-11-06).

use acp_client::ToolCallKind;
use std::path::{Component, Path, PathBuf};

/// What this chat owns, used for decisions.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    /// The chat folder (= the agent's cwd).
    pub chat_dir: &'a Path,
    /// Files / folders handed over by the user (absolute paths).
    pub attachments: &'a [PathBuf],
    /// Of those, the ones whose writes were set to "allowed from now on in this chat".
    pub write_grants: &'a [PathBuf],
}

/// A decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Allow without asking.
    Allow,
    /// Ask the user.
    Ask,
    /// Deny without asking (write one line of reason to the transcript).
    Deny(DenyReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// A write to a location that is neither the chat folder nor an attachment.
    WriteOutsideScope(PathBuf),
}

/// Decide one permission request. `paths` are the locations the tool call touches (relative to the folder).
pub fn judge(kind: Option<ToolCallKind>, paths: &[PathBuf], scope: Scope<'_>) -> Verdict {
    match kind {
        Some(ToolCallKind::Fetch) | Some(ToolCallKind::Think) => Verdict::Allow,
        // A command's touched locations are unknown, so the location table cannot decide it. Always ask.
        Some(ToolCallKind::Execute) => Verdict::Ask,
        Some(ToolCallKind::Read) | Some(ToolCallKind::Search) => {
            // A search that names no location targets cwd (= the chat folder).
            let readable = paths.iter().all(|path| {
                let path = absolute(path, scope.chat_dir);
                contains(scope.chat_dir, &path) || attachment_covering(&path, scope).is_some()
            });
            if readable {
                Verdict::Allow
            } else {
                Verdict::Ask
            }
        }
        Some(ToolCallKind::Edit) | Some(ToolCallKind::Delete) | Some(ToolCallKind::Move) => {
            if paths.is_empty() {
                return Verdict::Ask;
            }
            let mut needs_confirmation = false;
            for path in paths {
                let path = absolute(path, scope.chat_dir);
                if contains(scope.chat_dir, &path) {
                    continue;
                }
                match attachment_covering(&path, scope) {
                    Some(attachment) if scope.write_grants.contains(attachment) => {}
                    Some(_) => needs_confirmation = true,
                    None => return Verdict::Deny(DenyReason::WriteOutsideScope(path)),
                }
            }
            if needs_confirmation {
                Verdict::Ask
            } else {
                Verdict::Allow
            }
        }
        // Ask about things whose behavior is unknown, such as MCP tools.
        Some(ToolCallKind::Other) | None => Verdict::Ask,
    }
}

/// Attachments remembered when the user chooses "allow from now on" (those covering a write destination).
pub fn grants_for(paths: &[PathBuf], scope: Scope<'_>) -> Vec<PathBuf> {
    let mut grants: Vec<PathBuf> = Vec::new();
    for path in paths {
        let path = absolute(path, scope.chat_dir);
        if let Some(attachment) = attachment_covering(&path, scope) {
            if !grants.contains(attachment) && !scope.write_grants.contains(attachment) {
                grants.push(attachment.clone());
            }
        }
    }
    grants
}

fn attachment_covering<'a>(path: &Path, scope: Scope<'a>) -> Option<&'a PathBuf> {
    scope
        .attachments
        .iter()
        .find(|attachment| contains(attachment, path))
}

fn absolute(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Whether `path` is `base` itself or beneath it.
///
/// Folding `..` is not enough — a symlink placed in the folder (`artifacts/x -> ~/.ssh`) can escape.
/// Resolve the deepest existing ancestor to its real path before comparing.
fn contains(base: &Path, path: &Path) -> bool {
    resolve(path).starts_with(resolve(base))
}

fn resolve(path: &Path) -> PathBuf {
    let normalized = normalize(path);
    let mut existing = normalized.as_path();
    let mut remainder: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(real) = paths::canonicalize(existing) {
            let mut resolved = real;
            resolved.extend(remainder.iter().rev());
            return resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                remainder.push(name);
                existing = parent;
            }
            _ => return normalized,
        }
    }
}

/// Fold `.` and `..` literally (works for paths that do not exist yet).
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        chat_dir: PathBuf,
        note: PathBuf,
        blog: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!(
                "mycoder_chat_policy_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or(0)
            ));
            let chat_dir = root.join("documents/mycoder/2026-09-18 chat");
            let blog = root.join("work/blog");
            std::fs::create_dir_all(chat_dir.join("artifacts")).expect("chat_dir");
            std::fs::create_dir_all(&blog).expect("blog");
            let note = root.join("work/note.md");
            std::fs::write(&note, b"# note").expect("note");
            std::fs::write(blog.join("post.md"), b"# post").expect("post");
            Fixture {
                root,
                chat_dir,
                note,
                blog,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn scope<'a>(
        fixture: &'a Fixture,
        attachments: &'a [PathBuf],
        write_grants: &'a [PathBuf],
    ) -> Scope<'a> {
        Scope {
            chat_dir: &fixture.chat_dir,
            attachments,
            write_grants,
        }
    }

    #[test]
    fn the_chat_folder_is_free_to_read_and_write() {
        let fixture = Fixture::new("own");
        let scope = scope(&fixture, &[], &[]);
        let artifact = fixture.chat_dir.join("artifacts/timer.html");
        assert_eq!(
            judge(
                Some(ToolCallKind::Edit),
                std::slice::from_ref(&artifact),
                scope
            ),
            Verdict::Allow
        );
        assert_eq!(
            judge(Some(ToolCallKind::Read), &[artifact], scope),
            Verdict::Allow
        );
        // Relative paths are resolved against the folder.
        assert_eq!(
            judge(
                Some(ToolCallKind::Edit),
                &[PathBuf::from("artifacts/new.html")],
                scope
            ),
            Verdict::Allow
        );
        // A search that names no location targets cwd.
        assert_eq!(
            judge(Some(ToolCallKind::Search), &[], scope),
            Verdict::Allow
        );
    }

    #[test]
    fn an_attachment_reads_freely_but_the_first_write_asks() {
        let fixture = Fixture::new("attach");
        let attachments = vec![fixture.note.clone(), fixture.blog.clone()];
        let ungranted = scope(&fixture, &attachments, &[]);
        let post = fixture.blog.join("post.md");

        assert_eq!(
            judge(
                Some(ToolCallKind::Read),
                std::slice::from_ref(&fixture.note),
                ungranted
            ),
            Verdict::Allow
        );
        assert_eq!(
            judge(
                Some(ToolCallKind::Read),
                std::slice::from_ref(&post),
                ungranted
            ),
            Verdict::Allow
        );
        assert_eq!(
            judge(
                Some(ToolCallKind::Edit),
                std::slice::from_ref(&post),
                ungranted
            ),
            Verdict::Ask
        );

        // What "allow from now on" remembers is the attachment covering the write destination (here a folder).
        let grants = grants_for(std::slice::from_ref(&post), ungranted);
        assert_eq!(grants, vec![fixture.blog.clone()]);
        let granted = scope(&fixture, &attachments, &grants);
        assert_eq!(
            judge(Some(ToolCallKind::Edit), &[post], granted),
            Verdict::Allow
        );
        // Allowing a folder does not extend to a separately handed-over file.
        assert_eq!(
            judge(
                Some(ToolCallKind::Edit),
                std::slice::from_ref(&fixture.note),
                granted
            ),
            Verdict::Ask
        );
    }

    #[test]
    fn everything_else_asks_to_read_and_refuses_to_write() {
        let fixture = Fixture::new("outside");
        let scope = scope(&fixture, &[], &[]);
        let stranger = fixture.root.join("work/secret.txt");
        assert_eq!(
            judge(
                Some(ToolCallKind::Read),
                std::slice::from_ref(&stranger),
                scope
            ),
            Verdict::Ask
        );
        assert_eq!(
            judge(
                Some(ToolCallKind::Edit),
                std::slice::from_ref(&stranger),
                scope
            ),
            Verdict::Deny(DenyReason::WriteOutsideScope(stranger.clone()))
        );
        assert_eq!(
            judge(
                Some(ToolCallKind::Delete),
                std::slice::from_ref(&stranger),
                scope
            ),
            Verdict::Deny(DenyReason::WriteOutsideScope(stranger.clone()))
        );
        // Even when mixed with allowed locations, any outside path means deny.
        assert_eq!(
            judge(
                Some(ToolCallKind::Move),
                &[fixture.chat_dir.join("artifacts/a.html"), stranger.clone()],
                scope
            ),
            Verdict::Deny(DenyReason::WriteOutsideScope(stranger))
        );
    }

    #[test]
    fn dot_dot_does_not_climb_out_of_the_chat_folder() {
        let fixture = Fixture::new("dotdot");
        let scope = scope(&fixture, &[], &[]);
        let escaping = fixture.chat_dir.join("artifacts/../../../../work/note.md");
        assert!(matches!(
            judge(Some(ToolCallKind::Edit), &[escaping], scope),
            Verdict::Deny(DenyReason::WriteOutsideScope(_))
        ));
        assert!(matches!(
            judge(
                Some(ToolCallKind::Edit),
                &[PathBuf::from("../elsewhere/x.html")],
                scope
            ),
            Verdict::Deny(DenyReason::WriteOutsideScope(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_the_chat_folder_does_not_widen_it() {
        let fixture = Fixture::new("symlink");
        let scope = scope(&fixture, &[], &[]);
        let link = fixture.chat_dir.join("artifacts/out");
        std::os::unix::fs::symlink(fixture.root.join("work"), &link).expect("symlink");
        assert!(matches!(
            judge(Some(ToolCallKind::Edit), &[link.join("note.md")], scope),
            Verdict::Deny(DenyReason::WriteOutsideScope(_))
        ));
        // A file that does not exist yet is still judged as a symlink destination.
        assert!(matches!(
            judge(Some(ToolCallKind::Edit), &[link.join("new.md")], scope),
            Verdict::Deny(DenyReason::WriteOutsideScope(_))
        ));
    }

    #[test]
    fn the_web_is_open_and_commands_and_unknown_tools_ask() {
        let fixture = Fixture::new("kinds");
        let scope = scope(&fixture, &[], &[]);
        assert_eq!(judge(Some(ToolCallKind::Fetch), &[], scope), Verdict::Allow);
        // A command is always asked about, even one run inside the chat folder (it can still touch outside).
        assert_eq!(judge(Some(ToolCallKind::Execute), &[], scope), Verdict::Ask);
        assert_eq!(
            judge(
                Some(ToolCallKind::Execute),
                std::slice::from_ref(&fixture.chat_dir),
                scope
            ),
            Verdict::Ask
        );
        assert_eq!(judge(Some(ToolCallKind::Other), &[], scope), Verdict::Ask);
        assert_eq!(judge(None, &[], scope), Verdict::Ask);
        // A write with unknown location cannot be allowed or denied, so ask.
        assert_eq!(judge(Some(ToolCallKind::Edit), &[], scope), Verdict::Ask);
    }
}
