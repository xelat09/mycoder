use crate::workspace::*;
use project::{DiffBase, FileDiff};

/// The "current" side read before opening the diff tab.
enum CurrentText {
    Text(String),
    /// Missing from the working tree (a deleted file).
    Missing,
    /// Present but not readable as text (binary or read failure).
    Unreadable,
}

/// Read a file from the working tree (call from a background thread).
fn read_current_text(host: &dyn Host, path: &Path) -> CurrentText {
    if host.metadata(path).is_err() {
        return CurrentText::Missing;
    }
    match host.read_file(path) {
        Ok(content) => {
            String::from_utf8(content.bytes).map_or(CurrentText::Unreadable, CurrentText::Text)
        }
        Err(_unreadable) => CurrentText::Unreadable,
    }
}

impl Workspace {
    pub(crate) fn open_diff_tab(
        &mut self,
        _: &OpenDiff,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let (path, current) = {
            let view = editor.read(cx);
            let Some(path) = view.buffer().path().map(Path::to_path_buf) else {
                return;
            };
            (path, view.buffer().text())
        };
        self.open_diff_tab_for(path, Some(current), DiffBase::Head, window, cx);
    }

    /// Open a diff tab for the given file (from a Source Control row, ⌘ diff, or Fleet changes).
    /// If `current` is `None`, compare with the working tree contents. A Fleet task passes [`TaskSpace::diff_base`]
    /// (the commit at the time the task was branched). If there is no difference or comparison is impossible, show a toast rather than staying silent.
    pub(crate) fn open_diff_tab_for(
        &mut self,
        path: PathBuf,
        current: Option<String>,
        base: DiffBase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let from_buffer = current.is_some();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            let (diff, path, base) = cx
                .background_executor()
                .spawn(async move {
                    let current = match current {
                        Some(text) => CurrentText::Text(text),
                        None => read_current_text(host.as_ref(), &path),
                    };
                    let diff = match &current {
                        CurrentText::Text(text) => Some(project::diff_file_on(
                            host.as_ref(),
                            &path,
                            &base,
                            Some(text),
                        )),
                        CurrentText::Missing => {
                            Some(project::diff_file_on(host.as_ref(), &path, &base, None))
                        }
                        CurrentText::Unreadable => None,
                    };
                    (diff, path, base)
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                workspace.show_file_diff(path, &root, &base, diff, from_buffer, window, cx);
            });
        })
        .detach();
    }

    /// Show the comparison in a read-only diff tab or a toast. The title is `<name> ⇄ <comparison target>`;
    /// deleted files are marked as deleted in the title and heading.
    #[allow(clippy::too_many_arguments)]
    fn show_file_diff(
        &mut self,
        path: PathBuf,
        root: &Path,
        base: &DiffBase,
        diff: Option<FileDiff>,
        from_buffer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let label = base.label();
        let side = |path: &str, side: String| i18n::t!("difftab.header_side", "path" => path, "side" => side);
        let notice = match &diff {
            None => Some(i18n::t!("difftab.unreadable", "name" => &name)),
            Some(FileDiff::Unchanged) => {
                Some(i18n::t!("difftab.no_changes", "name" => &name, "base" => &label))
            }
            Some(FileDiff::Missing) => {
                Some(i18n::t!("difftab.missing", "name" => &name, "base" => &label))
            }
            Some(_) => None,
        };
        if let Some(notice) = notice {
            let color = self.accent();
            self.push_toast(SharedString::from(notice), color, cx);
            return;
        }
        let working_side = if from_buffer {
            i18n::t!("difftab.side_buffer")
        } else {
            i18n::t!("difftab.side_working_tree")
        };
        let (header, body, title) = match diff {
            Some(FileDiff::Modified(body)) => (
                format!(
                    "--- a/{}\n+++ b/{}\n",
                    side(&relative, label.clone()),
                    side(&relative, working_side)
                ),
                body,
                i18n::t!("difftab.title", "name" => &name, "base" => &label),
            ),
            Some(FileDiff::Added(body)) => (
                format!(
                    "--- /dev/null\n+++ b/{}\n",
                    side(&relative, i18n::t!("difftab.new_file"))
                ),
                body,
                i18n::t!("difftab.title", "name" => &name, "base" => &label),
            ),
            Some(FileDiff::Deleted(body)) => (
                format!(
                    "--- a/{}\n+++ {}\n",
                    side(&relative, label.clone()),
                    side("/dev/null", i18n::t!("difftab.deleted_file"))
                ),
                body,
                i18n::t!("difftab.title_deleted", "name" => &name, "base" => &label),
            ),
            Some(FileDiff::Unchanged | FileDiff::Missing) | None => return,
        };
        // Diffs are read in Editor tabs (Fleet has no editor of its own, following the same pattern as the changes list).
        self.chrome.fleet_mode = false;
        let mut buffer = Buffer::from_str(&format!("{header}{body}"));
        buffer.set_read_only(true);
        self.open_transient_tab(path.with_file_name(title), buffer, window, cx);
    }

    /// Move to the next/previous hunk header (@@ line) inside a diff tab (F7/⇧F7).
    pub(crate) fn step_hunk_header(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        editor.update(cx, |view, cx| {
            let snapshot = view.buffer().snapshot();
            let current_row = snapshot
                .byte_to_point(
                    view.buffer()
                        .selections()
                        .first()
                        .map(|s| s.head)
                        .unwrap_or(0),
                )
                .row;
            let rows: Vec<usize> = (0..snapshot.line_count())
                .filter(|row| snapshot.line_text(*row).starts_with("@@"))
                .collect();
            if rows.is_empty() {
                return;
            }
            let target = if delta > 0 {
                rows.iter()
                    .copied()
                    .find(|row| *row > current_row)
                    .unwrap_or(rows[0])
            } else {
                rows.iter()
                    .rev()
                    .copied()
                    .find(|row| *row < current_row)
                    .unwrap_or(*rows.last().unwrap())
            };
            view.reveal_position(target, 0, cx);
        });
    }

    /// Click on a diff bar in the gutter (opens the hunk popover).
    pub(crate) fn on_hunk_clicked(
        &mut self,
        hunk: project::DiffHunk,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.active_session_mut().editor_area.hunk_menu = Some((hunk, position));
        cx.notify();
    }

    /// Stage a hunk (only this hunk into the index).
    pub(crate) fn stage_hunk(&mut self, hunk: project::DiffHunk, cx: &mut Context<Self>) {
        self.active_session_mut().editor_area.hunk_menu = None;
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let (path, current) = {
            let view = editor.read(cx);
            let Some(path) = view.buffer().path().map(Path::to_path_buf) else {
                return;
            };
            (path, view.buffer().text())
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let head = project::head_text_on(host.as_ref(), &path).unwrap_or_default();
                    let repo = path
                        .ancestors()
                        .find(|dir| dir.join(".git").exists())
                        .map(Path::to_path_buf)
                        .unwrap_or(root);
                    let relative = path
                        .strip_prefix(&repo)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .to_string();
                    let head_lines: Vec<&str> = head.lines().collect();
                    let current_lines: Vec<&str> = current.lines().collect();
                    let patch =
                        project::hunk_patch_text(&relative, &head_lines, &current_lines, &hunk);
                    project::apply_patch_to_index_on(host.as_ref(), &repo, &patch)
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if let Err(error) = result {
                    eprintln!("failed to stage hunk: {error:#}");
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Revert a hunk (restore HEAD's content in the buffer; undoable).
    pub(crate) fn revert_hunk(&mut self, hunk: project::DiffHunk, cx: &mut Context<Self>) {
        self.active_session_mut().editor_area.hunk_menu = None;
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let Some(path) = editor.read(cx).buffer().path().map(Path::to_path_buf) else {
            return;
        };
        // HEAD's content requires a git call (an SSH round trip for remote). Fetch it in the background as with stage_hunk,
        // and perform only the replacement in the foreground (one transaction, undoable).
        cx.spawn(async move |_workspace, cx| {
            let head = cx
                .background_executor()
                .spawn(
                    async move { project::head_text_on(host.as_ref(), &path).unwrap_or_default() },
                )
                .await;
            editor.update(cx, |view, cx| {
                let head_lines: Vec<&str> = head.lines().collect();
                let replacement: String = head_lines
                    .iter()
                    .skip(hunk.old_range.start as usize)
                    .take(hunk.old_range.len())
                    .map(|line| format!("{line}\n"))
                    .collect();
                let snapshot = view.buffer().snapshot();
                let start_row = hunk.new_range.start as usize;
                let end_row = hunk.new_range.end as usize;
                let start = snapshot.point_to_byte(editor_core::Point::new(
                    start_row.min(snapshot.line_count().saturating_sub(1)),
                    0,
                ));
                let end = if hunk.new_range.is_empty() {
                    start // deleted hunk: insert HEAD lines at this position
                } else if end_row < snapshot.line_count() {
                    snapshot.point_to_byte(editor_core::Point::new(end_row, 0))
                } else {
                    view.buffer().len_bytes()
                };
                view.replace_ranges(&[start..end], &replacement, cx);
            });
        })
        .detach();
    }

    /// Copy the buffer-side text of a hunk.
    pub(crate) fn copy_hunk(&mut self, hunk: project::DiffHunk, cx: &mut Context<Self>) {
        self.active_session_mut().editor_area.hunk_menu = None;
        let Some(editor) = self.active_editor() else {
            return;
        };
        let text = {
            let view = editor.read(cx);
            let snapshot = view.buffer().snapshot();
            (hunk.new_range.start as usize..hunk.new_range.end as usize)
                .filter(|row| *row < snapshot.line_count())
                .map(|row| format!("{}\n", snapshot.line_text(row)))
                .collect::<String>()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.notify();
    }

    /// Hunk action popover (opened by a gutter click, M11-10).
    pub(crate) fn render_hunk_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (hunk, position) = self.active_session().editor_area.hunk_menu.clone()?;
        let theme = self.theme.clone();
        let item = |id: &'static str, label: String| {
            div()
                .id(id)
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let stage_hunk = hunk.clone();
        let revert_hunk_data = hunk.clone();
        let copy_hunk_data = hunk;
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.active_session_mut().editor_area.hunk_menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .left(position.x + px(8.))
                        .top(position.y)
                        .w(px(220.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .p(px(4.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(item("hunk-stage", i18n::t!("hunk.stage")).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.stage_hunk(stage_hunk.clone(), cx)
                            }),
                        ))
                        .child(item("hunk-revert", i18n::t!("hunk.revert")).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.revert_hunk(revert_hunk_data.clone(), cx)
                            }),
                        ))
                        .child(item("hunk-copy", i18n::t!("hunk.copy")).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.copy_hunk(copy_hunk_data.clone(), cx)
                            }),
                        ))
                        .child(item("hunk-diff", i18n::t!("hunk.open_diff")).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.active_session_mut().editor_area.hunk_menu = None;
                                this.open_diff_tab(&OpenDiff, window, cx)
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    // ── blame (dim origin shown at end of the caret line, M11-11) ──

    /// When the caret line changes, run `git blame -L` in the background after a 400ms debounce and
    /// reflect it in the end-of-line annotation. For dirty buffers this is an approximation based on HEAD (line shifts tolerated).
    pub(crate) fn schedule_blame(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        if self.active_editor().as_ref() != Some(editor) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let target = {
            let view = editor.read(cx);
            let Some(path) = view.buffer().path().map(Path::to_path_buf) else {
                // No annotation for untitled/scratch tabs.
                return;
            };
            let head = view
                .buffer()
                .selections()
                .first()
                .map(|s| s.head)
                .unwrap_or(0);
            let row = view.buffer().snapshot().byte_to_point(head).row;
            (path, row)
        };
        if self
            .active_session_mut()
            .editor_area
            .last_blame_target
            .as_ref()
            == Some(&target)
        {
            return; // do not recompute for the same line (blink or horizontal movement)
        }
        self.active_session_mut().editor_area.last_blame_target = Some(target.clone());
        self.active_session_mut().editor_area.blame_gen = self
            .active_session_mut()
            .editor_area
            .blame_gen
            .wrapping_add(1);
        let generation = self.active_session_mut().editor_area.blame_gen;
        let host = worktree.host().clone();
        let editor = editor.clone();
        let (path, row) = target;
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let latest = workspace
                .update(cx, |workspace, _| {
                    workspace.active_session_mut().editor_area.blame_gen == generation
                })
                .unwrap_or(false);
            if !latest {
                return;
            }
            let annotation = cx
                .background_executor()
                .spawn(async move { project::blame_line_on(host.as_ref(), &path, row as u32 + 1) })
                .await;
            let still_latest = workspace
                .update(cx, |workspace, _| {
                    workspace.active_session_mut().editor_area.blame_gen == generation
                })
                .unwrap_or(false);
            if !still_latest {
                return;
            }
            editor.update(cx, |view, cx| {
                let text = annotation.map(|line| match line {
                    project::BlameLine::Uncommitted => i18n::t!("editor.blame_uncommitted"),
                    project::BlameLine::Commit(text) => text,
                });
                view.set_line_annotation(text.map(|text| (row, SharedString::from(text))), cx);
            });
        })
        .detach();
    }

    // ── symbols (⌘⇧O outline / ⌘T workspace, M11) ──

    // ⌘⇧O: tree-sitter outline in a Picker (no LSP needed; supported languages only).
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fleet's "Changes" compares against the commit at task creation (comparing with HEAD hides committed changes).
    #[test]
    fn task_diffs_compare_against_the_task_base() {
        let mut space = TaskSpace {
            id: SpaceId("space-test".into()),
            repository_id: "local:/repo/.git".into(),
            title: SharedString::from("task"),
            kind: SpaceKind::Task,
            phase: TaskPhase::Working,
            base_oid: Some("0123456789abcdef".into()),
            head_oid: Some("fedcba9876543210".into()),
            result_summary: None,
            created_at_ms: 0,
            linked: true,
            parent: None,
            captain_origin: false,
        };
        assert_eq!(
            space.diff_base(),
            DiffBase::Commit("0123456789abcdef".into())
        );
        assert_eq!(space.diff_base().label(), "0123456");
        // Frames without a base (integration target, before restore) compare against HEAD.
        space.base_oid = None;
        assert_eq!(space.diff_base(), DiffBase::Head);
    }
}
