//! Dropping files from Finder onto the editor (O29, image drops).
//!
//! - **Image onto Markdown** → copy the image into the .md file's folder (if the image is already
//!   inside the project, reference it in place without copying), and insert
//!   `![name](relative-path)` at the caret (one per line; ⌘Z restores the text).
//!   If a file with the same name exists, pick another name such as `name-1.png` (never overwrite).
//! - Anything else (not an image, not Markdown, or a mix of images and other files) → open the
//!   dropped files in tabs (folders are not opened; use the rail's ＋ to open a project).
//!
//! Local projects only (dropped paths are local).

use crate::workspace::image_view::is_image_path;
use crate::workspace::*;
use std::path::Component;

/// Whether this is a Markdown file (same check as language detection).
fn is_markdown_path(path: &Path) -> bool {
    lang::language_for_path(path) == Some(lang::LanguageId::Markdown)
}

/// A destination in `directory` that won't overwrite `name` (falls back to `name-1.ext`,
/// `name-2.ext`, ...).
fn unused_destination(directory: &Path, name: &std::ffi::OsStr) -> anyhow::Result<PathBuf> {
    let first = directory.join(name);
    if first.symlink_metadata().is_err() {
        return Ok(first);
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    for index in 1..1000 {
        let candidate = directory.join(format!("{stem}-{index}{extension}"));
        if candidate.symlink_metadata().is_err() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("could not pick a destination name: {}", first.display())
}

/// Place an image where Markdown can reference it. If it is inside the project, leave it in place
/// (no copy); otherwise copy it into `document_dir`. Returns the destination and whether it was copied.
fn place_image(
    source: &Path,
    document_dir: &Path,
    project_root: &Path,
) -> anyhow::Result<(PathBuf, bool)> {
    let source = paths::canonicalize_or_keep(source);
    if source.starts_with(paths::canonicalize_or_keep(project_root)) {
        return Ok((source, false));
    }
    let name = source
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("could not get a name: {}", source.display()))?;
    let destination = unused_destination(document_dir, name)?;
    std::fs::copy(&source, &destination)
        .map_err(|error| anyhow::anyhow!("could not copy: {}: {error}", source.display()))?;
    Ok((destination, true))
}

/// Relative path from `from_dir` to `to` (with `/` separators). If they share no root (different
/// drives), return `to`'s absolute path with `/` separators.
fn relative_link(from_dir: &Path, to: &Path) -> String {
    let from: Vec<Component> = from_dir.components().collect();
    let target: Vec<Component> = to.components().collect();
    let common = from
        .iter()
        .zip(&target)
        .take_while(|(left, right)| left == right)
        .count();
    let name = |component: &Component| component.as_os_str().to_string_lossy().to_string();
    if common == 0 {
        return to.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = vec!["..".to_string(); from.len() - common];
    parts.extend(target[common..].iter().map(name));
    parts.join("/")
}

/// `![name](relative-path)`. The name is the filename without extension (with `[` and `]` escaped);
/// spaces and parentheses in the path are percent-encoded so the Markdown link doesn't break.
pub(crate) fn markdown_image_link(image: &Path, document_dir: &Path) -> String {
    let alt = image
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default()
        .replace('[', "\\[")
        .replace(']', "\\]");
    let target = relative_link(document_dir, image)
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29");
    format!("![{alt}]({target})")
}

impl Workspace {
    /// `paths` dropped from Finder onto the editor (`target` = the editor in the pane where the
    /// drop happened, `None` = the current tab in the main pane). `position` is the drop location
    /// in window coordinates, where the image link is inserted.
    pub(crate) fn drop_paths_on_editor(
        &mut self,
        paths: Vec<PathBuf>,
        target: Option<Entity<EditorView>>,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let files: Vec<PathBuf> = paths.into_iter().filter(|path| path.is_file()).collect();
        if files.is_empty() {
            return;
        }
        let editor = target.or_else(|| self.active_editor());
        let document = editor.as_ref().and_then(|editor| {
            editor
                .read(cx)
                .buffer()
                .path()
                .filter(|path| is_markdown_path(path))
                .map(Path::to_path_buf)
        });
        if let (Some(editor), Some(document)) = (editor, document) {
            if files.iter().all(|file| is_image_path(file)) {
                let root = worktree.root().to_path_buf();
                self.insert_dropped_images(&editor, &document, &files, &root, position, window, cx);
                return;
            }
        }
        for file in files {
            self.open_file(file, window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_dropped_images(
        &mut self,
        editor: &Entity<EditorView>,
        document: &Path,
        images: &[PathBuf],
        project_root: &Path,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document_dir) = document.parent() else {
            return;
        };
        let mut links = Vec::new();
        let mut copied = false;
        let mut first_error = None;
        for image in images {
            match place_image(image, document_dir, project_root) {
                Ok((placed, was_copied)) => {
                    copied |= was_copied;
                    links.push(markdown_image_link(&placed, document_dir));
                }
                Err(error) => first_error = first_error.or(Some(error)),
            }
        }
        if !links.is_empty() {
            let text = links.join("\n");
            editor.update(cx, |view, cx| {
                view.insert_dropped_text(position, &text, window, cx)
            });
        }
        if copied {
            self.refresh_active_explorer(cx);
            self.refresh_git_status(cx);
        }
        if let Some(error) = first_error {
            self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_relative_and_safe_inside_markdown() {
        assert_eq!(
            markdown_image_link(Path::new("/p/docs/shot.png"), Path::new("/p/docs")),
            "![shot](shot.png)"
        );
        assert_eq!(
            markdown_image_link(Path::new("/p/assets/logo.svg"), Path::new("/p/docs/guide")),
            "![logo](../../assets/logo.svg)"
        );
        assert_eq!(
            markdown_image_link(
                Path::new("/p/docs/Screen Shot (2).png"),
                Path::new("/p/docs")
            ),
            "![Screen Shot (2)](Screen%20Shot%20%282%29.png)",
            "spaces and parentheses are percent-encoded"
        );
        assert_eq!(
            markdown_image_link(Path::new("/p/docs/a[1].png"), Path::new("/p/docs")),
            "![a\\[1\\]](a[1].png)"
        );
    }

    #[gpui::test]
    fn images_dropped_on_markdown_are_copied_and_linked(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!("mycoder_editor_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("project/docs")).unwrap();
        std::fs::create_dir_all(base.join("project/assets")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        let base = paths::canonicalize(&base).unwrap();
        let project = base.join("project");
        std::fs::write(project.join("docs/readme.md"), "# Title\n").unwrap();
        std::fs::write(project.join("assets/logo.png"), b"png").unwrap();
        std::fs::write(project.join("notes.txt"), "notes\n").unwrap();
        std::fs::write(base.join("outside/shot.png"), b"png").unwrap();
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file(project.join("docs/readme.md"), window, cx);
        });
        cx.run_until_parked();
        let text = |workspace: &Workspace, cx: &App| {
            workspace
                .active_editor()
                .map(|editor| editor.read(cx).buffer().text())
                .unwrap_or_default()
        };

        // Outside image → copy next to the .md and link; the second drop avoids the name.
        // An image inside the project is only referenced.
        workspace.update_in(cx, |workspace, window, cx| {
            let outside = base.join("outside/shot.png");
            workspace.drop_paths_on_editor(vec![outside.clone()], None, None, window, cx);
            workspace.drop_paths_on_editor(vec![outside], None, None, window, cx);
            let logo = project.join("assets/logo.png");
            workspace.drop_paths_on_editor(vec![logo], None, None, window, cx);
        });
        assert!(project.join("docs/shot.png").is_file());
        assert!(project.join("docs/shot-1.png").is_file(), "don't overwrite");
        assert!(
            !project.join("docs/logo.png").exists(),
            "don't copy images inside the project"
        );
        workspace.update_in(cx, |workspace, _window, cx| {
            let text = text(workspace, cx);
            assert!(text.contains("![shot](shot.png)"), "{text}");
            assert!(text.contains("![shot-1](shot-1.png)"), "{text}");
            assert!(text.contains("![logo](../assets/logo.png)"), "{text}");
        });

        // Non-image files are opened (no text is added to the Markdown).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.drop_paths_on_editor(vec![project.join("notes.txt")], None, None, window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(
                workspace
                    .active_tab_path()
                    .is_some_and(|path| path.ends_with("notes.txt")),
                "open dropped files in tabs"
            );
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 2);
        });
        let _ = std::fs::remove_dir_all(&base);
    }
}
