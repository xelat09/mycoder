use crate::workspace::*;
use project::file_operations::{FileOperation, UndoError};

impl Workspace {
    pub(crate) fn explorer_mode(&self, cx: &App) -> ExplorerView {
        self.active_session().explorer.read(cx).view()
    }

    pub(crate) fn explorer_naming(&self, cx: &App) -> Option<ExplorerNaming> {
        self.active_session().explorer.read(cx).naming()
    }

    pub(crate) fn explorer_context_menu(&self, cx: &App) -> Option<ExplorerContextMenu> {
        self.active_session().explorer.read(cx).context_menu()
    }

    /// Focus the Explorer (so ⌘Z undoes file operations, H30). During inline naming
    /// do not steal focus from the input field (keys for the half-typed name would be lost).
    pub(crate) fn focus_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer_naming(cx).is_some() {
            return;
        }
        let handle = self.chrome.explorer_focus.clone();
        window.focus(&handle, cx);
    }

    /// Keys while the Explorer has focus. Escape first closes anything open (discard confirmation, right-click
    /// menu); if nothing is open, return to the work surface (same exit as the rail).
    pub(crate) fn on_explorer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
            return;
        }
        if self.explorer_naming(cx).is_some() {
            return; // naming handles Escape itself (`on_naming_key_down`)
        }
        if self
            .active_session_mut()
            .explorer
            .read(cx)
            .discard_confirm()
            .is_some()
        {
            self.cancel_discard(cx);
        } else if self.explorer_context_menu(cx).is_some() {
            self.hide_context_menu(cx);
            cx.notify();
        } else {
            self.focus_session_surface(false, false, window, cx);
        }
        cx.stop_propagation();
    }

    /// Push one user operation's worth of file changes onto the active project's undo history.
    pub(crate) fn record_file_operations(&mut self, operations: Vec<FileOperation>) {
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.history.record(operations);
        }
    }

    /// ⌘Z (only when the Explorer has focus, H30): undo the last file operation.
    /// If it cannot be undone (not in the trash, a same-named file at the destination, etc.), show the reason in a toast.
    pub(crate) fn undo_file_operation(
        &mut self,
        _: &UndoFileOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Do nothing while naming is in progress (files moving behind a half-typed name would be surprising).
        if self.explorer_naming(cx).is_some() {
            return;
        }
        let active = self.project_sessions.active;
        let Some(step) = self
            .project_sessions
            .slot_mut(active)
            .and_then(|slot| slot.explorer.history.pop())
        else {
            self.push_toast(
                SharedString::from(i18n::t!("explorer.undo_empty")),
                self.accent(),
                cx,
            );
            return;
        };
        // Paths that will be removed or moved back (created files, move destinations). Close open tabs first
        // (so saving to the old path does not resurrect the file, same as for renames). But if there are unsaved
        // changes, do not undo (one undo must not lose what the user typed).
        let vanishing: Vec<PathBuf> = step
            .iter()
            .filter_map(|operation| match operation {
                FileOperation::Created { path } => Some(path.clone()),
                FileOperation::Moved { to, .. } => Some(to.clone()),
                FileOperation::Trashed { .. } => None,
            })
            .collect();
        let dirty = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .find(|tab| {
                vanishing.iter().any(|path| tab.path.starts_with(path)) && tab.is_dirty(cx)
            });
        if let Some(tab) = dirty {
            let message = i18n::t!("explorer.undo_dirty", "name" => file_label(&tab.path));
            if let Some(slot) = self.project_sessions.slot_mut(active) {
                slot.explorer.history.record(step);
            }
            self.push_toast(SharedString::from(message), self.accent(), cx);
            return;
        }
        while let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| vanishing.iter().any(|path| tab.path.starts_with(path)))
        {
            self.close_tab_at(index, window, cx);
        }
        let result = project::file_operations::undo_file_operations_local(&step);
        let message = match &result {
            Ok(()) => undo_done_message(&step),
            Err(error) => {
                eprintln!("cannot undo the file operation: {error}");
                undo_error_message(error)
            }
        };
        if result.is_ok() {
            // Select the restored path so it is visible where the tree returned to.
            let restored = step.first().and_then(|operation| match operation {
                FileOperation::Moved { from, .. } => Some(from.clone()),
                FileOperation::Trashed { original, .. } => Some(original.clone()),
                FileOperation::Created { .. } => None,
            });
            if let Some(slot) = self.project_sessions.slot_mut(active) {
                slot.explorer.selected = restored;
            }
        }
        self.refresh_active_explorer(cx);
        self.refresh_git_status(cx);
        self.push_toast(SharedString::from(message), self.accent(), cx);
        self.focus_explorer(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            if slot.explorer.expanded.contains(&path) {
                slot.explorer.expanded.remove(&path);
            } else {
                slot.explorer.expanded.insert(path);
            }
            self.refresh_active_explorer(cx);
            cx.notify();
        }
    }

    /// Rebuild the active project's tree ([`Self::refresh_explorer_for`]).
    pub(crate) fn refresh_active_explorer(&mut self, cx: &mut Context<Self>) {
        let active = self.project_sessions.active;
        self.refresh_explorer_for(active, cx);
    }

    /// Rebuild the Explorer tree for project `index`.
    pub(crate) fn refresh_explorer_for(&mut self, index: usize, _cx: &mut Context<Self>) {
        let Some(slot) = self.project_sessions.projects.get_mut(index) else {
            return;
        };
        slot.refresh();
    }

    /// Switch the Explorer's display mode (bottom-left switcher).
    /// Column view needs width, so widen it if narrow (the user can drag to adjust afterwards).
    pub(crate) fn set_explorer_view(&mut self, view: ExplorerView, cx: &mut Context<Self>) {
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| explorer.set_view(view, cx));
        if view == ExplorerView::Columns && self.chrome.explorer_width < 440.0 {
            self.chrome.explorer_width = 440.0;
        }
        cx.notify();
    }

    /// Enter `dir` in column / icon view (updates the current folder). Also used when clicking a breadcrumb ancestor.
    /// **When navigating outside the root** (into a neighbouring repository), tree view cannot reflect current_dir, so
    /// automatically switch to column (Finder-style) view (M5 acceptance: navigating up with the mouse alone).
    pub(crate) fn enter_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let outside = self
            .active_slot()
            .map(|slot| !dir.starts_with(slot.worktree.root()))
            .unwrap_or(false);
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.current_dir = Some(dir.clone());
            slot.explorer.selected = Some(dir);
        }
        self.refresh_active_explorer(cx);
        if outside && self.explorer_mode(cx) == ExplorerView::Tree {
            self.active_session_mut()
                .explorer
                .update(cx, |explorer, cx| {
                    explorer.set_view(ExplorerView::Columns, cx)
                });
        }
        cx.notify();
    }

    /// Show the Explorer's right-click menu (records the target and position).
    pub(crate) fn show_context_menu(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| {
                explorer.show_context_menu(
                    ExplorerContextMenu {
                        path,
                        is_dir,
                        background: false,
                        position,
                    },
                    cx,
                )
            });
        cx.notify();
    }

    /// Show the right-click menu for the margin (`dir` = that view's contextual folder).
    pub(crate) fn show_background_menu(
        &mut self,
        dir: PathBuf,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| {
                explorer.show_context_menu(
                    ExplorerContextMenu {
                        path: dir,
                        is_dir: true,
                        background: true,
                        position,
                    },
                    cx,
                )
            });
        cx.notify();
    }

    /// Right-click on a row or cell. The outer margin also accepts right-clicks ([`Self::right_click_background`]), so
    /// stop propagation so the row's menu is not overwritten by the margin's. Stopping it also prevents the dock's focus movement
    /// (menu "Move to Trash" → undo with ⌘Z, H30) from arriving, so we move focus here.
    pub(crate) fn right_click_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus_explorer(window, cx);
        self.show_context_menu(path, is_dir, event.position, cx);
    }

    /// Right-click in the margin (outside a row) = menu of that view's contextual folder. An empty folder has no
    /// rows, so this is the only entry point for creating files and showing in Finder (user request, 2026-10-05).
    pub(crate) fn right_click_background(
        &mut self,
        dir: PathBuf,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus_explorer(window, cx);
        self.show_background_menu(dir, event.position, cx);
    }

    // /// Close the right-click menu (on outside click or after an action).
    // ── tree file operations (M10) ──
    /// Start inline naming (new file / folder = inside or beside `base`; rename = `target`'s name).
    pub(crate) fn start_naming(
        &mut self,
        kind: NamingKind,
        base: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (parent, target, initial) = match kind {
            NamingKind::Rename => {
                let parent = base
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| base.clone());
                let name = base
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                (parent, Some(base), name)
            }
            _ => {
                let parent = if is_dir {
                    base
                } else {
                    base.parent().map(Path::to_path_buf).unwrap_or(base)
                };
                (parent, None, String::new())
            }
        };
        // Expand the parent folder so the input row is visible. Column / icon views can only show input inside the
        // folder being viewed, so for a new item we enter the destination folder first, then type the name (like Finder's New Folder).
        let enter_parent =
            kind != NamingKind::Rename && self.explorer_mode(cx) != ExplorerView::Tree;
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.expanded.insert(parent.clone());
            if enter_parent {
                slot.explorer.current_dir = Some(parent.clone());
            }
        }
        self.refresh_active_explorer(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| {
                explorer.set_naming(
                    ExplorerNaming {
                        kind,
                        parent,
                        target,
                        value: initial,
                        focus,
                    },
                    cx,
                )
            });
        self.reveal_naming_row(cx);
        self.hide_context_menu(cx);
        cx.notify();
    }

    /// Bring the naming input row into view in the tree. The tree only draws visible rows, so if
    /// "New File" is chosen in an off-screen folder, the input row would be drawn off-screen.
    fn reveal_naming_row(&mut self, cx: &mut Context<Self>) {
        let Some(naming) = self.explorer_naming(cx) else {
            return;
        };
        let Some(slot) = self.active_slot() else {
            return;
        };
        let display_rows = explorer::tree_display_rows(
            &slot.explorer.rows,
            Some(naming.placement()),
            slot.worktree.root(),
        );
        if let Some(index) = display_rows
            .iter()
            .position(|row| matches!(row, explorer::TreeDisplayRow::Naming { .. }))
        {
            self.chrome
                .explorer_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
    }

    /// Confirm inline naming (Enter). Perform the create / rename and update the tree.
    pub(crate) fn confirm_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = self
            .active_session_mut()
            .explorer
            .update(cx, |explorer, cx| explorer.take_naming(cx))
        else {
            return;
        };
        let name = naming.value.trim();
        if name.is_empty() || name.contains('/') {
            eprintln!("invalid name: {name:?}");
            cx.notify();
            return;
        }
        let destination = naming.parent.join(name);
        let result = match naming.kind {
            NamingKind::NewFile => project::create_file_local(&destination),
            NamingKind::NewDir => project::create_dir_local(&destination),
            NamingKind::Rename => match &naming.target {
                Some(target) => {
                    // Close open tabs before renaming (to prevent saving to the old path resurrecting the file, v1).
                    if let Some(index) = self
                        .active_session_mut()
                        .editor_area
                        .tabs
                        .iter()
                        .position(|tab| &tab.path == target)
                    {
                        self.close_tab_at(index, window, cx);
                    }
                    project::rename_local(target, &destination)
                }
                None => Ok(()),
            },
        };
        match result {
            Ok(()) => {
                let operation = match (naming.kind, naming.target) {
                    (NamingKind::Rename, Some(target)) => FileOperation::Moved {
                        from: target,
                        to: destination.clone(),
                    },
                    _ => FileOperation::Created {
                        path: destination.clone(),
                    },
                };
                self.record_file_operations(vec![operation]);
                if naming.kind == NamingKind::NewFile {
                    self.open_file(destination.clone(), window, cx);
                } else {
                    // Keep focus in the tree so ⌘Z can undo a rename or new folder immediately afterwards.
                    self.focus_explorer(window, cx);
                }
                let active = self.project_sessions.active;
                if let Some(slot) = self.project_sessions.slot_mut(active) {
                    slot.explorer.selected = Some(destination);
                }
                self.refresh_active_explorer(cx);
                self.refresh_git_status(cx);
            }
            Err(error) => eprintln!("file operation failed: {error:#}"),
        }
        cx.notify();
    }

    /// Cancel inline naming (Esc or outside click).
    pub(crate) fn cancel_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let naming = self
            .active_session_mut()
            .explorer
            .update(cx, |explorer, cx| explorer.take_naming(cx));
        if naming.is_some() {
            match self.active_editor() {
                Some(editor) => {
                    let handle = editor.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
                None => window.focus(&self.focus_handle, cx),
            }
            cx.notify();
        }
    }

    /// Key handling for the naming input (handwritten like the search panel).
    pub(crate) fn on_naming_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_naming(window, cx),
            "enter" => self.confirm_naming(window, cx),
            "backspace" => {
                self.active_session_mut()
                    .explorer
                    .update(cx, |explorer, cx| {
                        explorer.update_naming(
                            |naming| {
                                naming.value.pop();
                            },
                            cx,
                        )
                    });
            }
            "v" if event.keystroke.modifiers.platform => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.active_session_mut()
                        .explorer
                        .update(cx, |explorer, cx| {
                            explorer.update_naming(|naming| naming.value.push_str(text.trim()), cx)
                        });
                }
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                let Some(text) = &event.keystroke.key_char else {
                    return;
                };
                if text.is_empty() || text.chars().any(char::is_control) {
                    return;
                }
                self.active_session_mut()
                    .explorer
                    .update(cx, |explorer, cx| {
                        explorer.update_naming(|naming| naming.value.push_str(text), cx)
                    });
            }
        }
    }

    /// Drag-and-drop move within the Explorer (Finder-style, local only in M10): move `source` into `target_dir`.
    /// Dropping into the same parent, or onto itself / a descendant, is a no-op. Never overwrite (same rejection as `rename_local`).
    pub(crate) fn move_entry_by_drop(
        &mut self,
        source: PathBuf,
        target_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target_dir.starts_with(&source) || source.parent() == Some(target_dir.as_path()) {
            return;
        }
        let Some(name) = source.file_name().map(|name| name.to_os_string()) else {
            return;
        };
        let destination = target_dir.join(name);
        // Reject overwrites **before** closing tabs (`rename_local` also rejects, but closing first would lose the tab on failure).
        if destination.exists() {
            self.push_toast(
                SharedString::from(i18n::t!("explorer.drop_exists")),
                self.accent(),
                cx,
            );
            return;
        }
        // Close open tabs for the moved item (and its contents if a folder) first (prevent resurrection via the old path, same as rename).
        while let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path.starts_with(&source))
        {
            self.close_tab_at(index, window, cx);
        }
        match project::rename_local(&source, &destination) {
            Ok(()) => {
                self.record_file_operations(vec![FileOperation::Moved {
                    from: source,
                    to: destination.clone(),
                }]);
                let active = self.project_sessions.active;
                if let Some(slot) = self.project_sessions.slot_mut(active) {
                    slot.explorer.selected = Some(destination);
                }
                self.refresh_active_explorer(cx);
                self.refresh_git_status(cx);
            }
            Err(error) => {
                self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx)
            }
        }
        cx.notify();
    }

    /// Drag-and-drop from Finder (`ExternalPaths`): **copy** dropped paths into `target_dir`
    /// (the safe side, same as VSCode: the source is not moved). A path already there, or dropping a folder into its own subtree,
    /// is a no-op. Same names are not overwritten but refused with a toast (if several are dropped, only the first error is shown).
    pub(crate) fn copy_external_paths_by_drop(
        &mut self,
        sources: &[PathBuf],
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let mut copied = Vec::new();
        let mut first_error = None;
        for source in sources {
            if source.parent() == Some(target_dir.as_path()) || target_dir.starts_with(source) {
                continue;
            }
            match project::copy_into_local(source, &target_dir) {
                Ok(destination) => copied.push(destination),
                Err(error) => first_error = first_error.or(Some(error)),
            }
        }
        // One drop = one undo step (⌘Z reverts the whole thing).
        self.record_file_operations(
            copied
                .iter()
                .map(|path| FileOperation::Created { path: path.clone() })
                .collect(),
        );
        if let Some(destination) = copied.pop() {
            let active = self.project_sessions.active;
            if let Some(slot) = self.project_sessions.slot_mut(active) {
                slot.explorer.selected = Some(destination);
            }
            self.refresh_active_explorer(cx);
            self.refresh_git_status(cx);
        }
        if let Some(error) = first_error {
            self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx);
        }
        cx.notify();
    }

    /// Duplicate (`name copy.ext`) → update the tree.
    pub(crate) fn duplicate_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        match project::duplicate_local(&path) {
            Ok(copy) => {
                self.record_file_operations(vec![FileOperation::Created { path: copy.clone() }]);
                let active = self.project_sessions.active;
                if let Some(slot) = self.project_sessions.slot_mut(active) {
                    slot.explorer.selected = Some(copy);
                }
                self.refresh_active_explorer(cx);
                self.refresh_git_status(cx);
            }
            Err(error) => eprintln!("duplication failed: {error:#}"),
        }
        cx.notify();
    }

    /// Move to the OS trash (never permanently delete). Close open tabs first.
    pub(crate) fn trash_entry(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_context_menu(cx);
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            self.close_tab_at(index, window, cx);
        }
        match project::move_to_trash_local(&path) {
            Ok(trashed) => {
                // Remember the location inside the trash (so ⌘Z can restore it; if unknown, report that it cannot be restored).
                self.record_file_operations(vec![FileOperation::Trashed {
                    original: path.clone(),
                    trashed,
                }]);
                let active = self.project_sessions.active;
                if let Some(slot) = self.project_sessions.slot_mut(active) {
                    if slot.explorer.selected.as_ref() == Some(&path) {
                        slot.explorer.selected = None;
                    }
                }
                self.refresh_active_explorer(cx);
                self.refresh_git_status(cx);
            }
            Err(error) => eprintln!("cannot move to the trash: {error:#}"),
        }
        cx.notify();
    }

    /// Right-click "Stage" (D16): run `git add -- <path>` in the background. Show failures in a toast.
    pub(crate) fn stage_from_explorer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::stage_path_on(host.as_ref(), &root, &path) })
                .await;
            let updated = workspace.update(cx, |workspace, cx| {
                if let Err(error) = result {
                    workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    );
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("cannot finish staging: {error:#}");
            }
        })
        .detach();
    }

    /// Right-click "Discard Changes…": an irreversible operation, so ask for confirmation first.
    pub(crate) fn ask_discard(
        &mut self,
        path: PathBuf,
        status: StatusKind,
        cx: &mut Context<Self>,
    ) {
        self.hide_context_menu(cx);
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| {
                explorer.set_discard_confirm(Some(explorer::DiscardConfirm { path, status }), cx)
            });
        cx.notify();
    }

    pub(crate) fn cancel_discard(&mut self, cx: &mut Context<Self>) {
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| explorer.set_discard_confirm(None, cx));
        cx.notify();
    }

    /// Confirmation's "Discard": restore to HEAD's content (`git restore`, background). Files with no git state to restore
    /// (untracked or only added) are moved to the trash so the Explorer's ⌘Z can restore them.
    pub(crate) fn confirm_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self
            .active_session_mut()
            .explorer
            .read(cx)
            .discard_confirm()
        else {
            return;
        };
        self.cancel_discard(cx);
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let path = confirm.path;
        cx.spawn(async move |_workspace, cx| {
            let git_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { project::discard_path_on(host.as_ref(), &root, &git_path) })
                .await;
            let updated = handle.update(cx, |workspace, window, cx| {
                workspace.finish_discard(path, result, window, cx)
            });
            if let Err(error) = updated {
                eprintln!("cannot finish discarding changes: {error:#}");
            }
        })
        .detach();
    }

    fn finish_discard(
        &mut self,
        path: PathBuf,
        result: anyhow::Result<project::DiscardOutcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(project::DiscardOutcome::Restored) => {}
            // If it was only added and is no longer in the worktree (deleted), there is nothing to clean up.
            Ok(project::DiscardOutcome::Untracked) if path.symlink_metadata().is_err() => {}
            Ok(project::DiscardOutcome::Untracked) => {
                while let Some(index) = self
                    .active_session_mut()
                    .editor_area
                    .tabs
                    .iter()
                    .position(|tab| tab.path == path)
                {
                    self.close_tab_at(index, window, cx);
                }
                match project::move_to_trash_local(&path) {
                    Ok(trashed) => self.record_file_operations(vec![FileOperation::Trashed {
                        original: path.clone(),
                        trashed,
                    }]),
                    Err(error) => {
                        self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx)
                    }
                }
            }
            Err(error) => {
                self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx)
            }
        }
        self.refresh_active_explorer(cx);
        self.refresh_git_status(cx);
        cx.notify();
    }

    pub(crate) fn hide_context_menu(&mut self, cx: &mut Context<Self>) {
        self.active_session_mut()
            .explorer
            .update(cx, |explorer, cx| explorer.hide_context_menu(cx));
    }

    /// Open a folder as a project in a **new window** (the core of the window model).
    /// Rail +: native folder picker → **add the chosen folder to this window's rail**.
    pub(crate) fn add_project_via_dialog(&mut self, cx: &mut Context<Self>) {
        // Reentrancy guard: ignore if a dialog is already open (so repeated + clicks do not open many Finders).
        if self.overlays.add_project_dialog_open {
            return;
        }
        self.overlays.add_project_dialog_open = true;
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!("rail.add_prompt"))),
        });
        cx.spawn(async move |workspace, cx| {
            let result = receiver.await;
            // Reset the flag on every path: success, cancel, or failure (do not forget on an early return).
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.overlays.add_project_dialog_open = false;
                if let Ok(Ok(Some(paths))) = result {
                    if let Some(path) = paths.into_iter().next() {
                        workspace.add_project_slot(path, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Record in "Recent Projects" (for the "Recent" section of the unified "+" open). The home (browsing entry) is
    /// not recorded.
    pub(crate) fn record_recent_project(&self, _host: &dyn Host, path: &Path, cx: &App) {
        cx.add_recent_document(path);
        let Some(storage) = self.persistence.storage.as_ref() else {
            return;
        };
        let path_str = path.to_string_lossy().to_string();
        if path_str.is_empty() || path_str == "/" {
            return; // do not record home / the browsing entry in "Recent" (home is not a project)
        }
        let name = path
            .file_name()
            .map(|component| component.to_string_lossy().to_string())
            .filter(|component| !component.is_empty())
            .unwrap_or_else(|| path_str.clone());
        let _ = storage.record_local_project(&path_str, &name);
    }

    /// Add a folder as a new project slot on the rail (if already present, just switch).
    /// Via the + dialog: add a local folder to the rail (switch if already present). Also record in "Recent".
    pub(crate) fn add_project_slot(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let host: Arc<dyn Host> = host::LocalHost::shared();
        self.record_recent_project(host.as_ref(), &path, cx);
        self.open_folder_in_rail(host, path, None, cx);
    }

    /// Paths arriving from Finder's "Open With" / the Dock's recent list / a drop on the Dock icon
    /// (main's `cx.on_open_urls` → via a channel, paired with CFBundleDocumentTypes, M13).
    /// Folder = add to the rail and switch (`add_project_slot`); file = open in the active project.
    /// If a single file arrives with no project open, first open its parent folder as a project, then open the file.
    pub fn open_external_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            if path.is_dir() {
                self.add_project_slot(path, cx);
                // An external open has a Window. A hidden window gets no further render, so
                // complete here the switch that the rail addition queued.
                if let Some(index) = self.take_pending_project_switch() {
                    self.switch_project(index, window, cx);
                }
                continue;
            }
            if self.project_sessions.projects.is_empty() {
                if let Some(parent) = path.parent() {
                    self.add_project_slot(parent.to_path_buf(), cx);
                }
            }
            self.open_file_then(path, window, cx, |_, _| {});
        }
    }

    /// Open a folder in **this window's rail** (switch if already present). No new window is created
    /// — this is the default path for branches / worktrees (a new window requires the explicit rail right-click → "Open in New Window", M10-2).
    /// Passing `branch` records it as a "linked worktree tab" and enables right-click worktree / branch deletion.
    /// Branches of the same repository tend to collide with the parent's identity color → pick an unused color to preserve orientation.
    pub(crate) fn open_folder_in_rail(
        &mut self,
        host: Arc<dyn Host>,
        path: PathBuf,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.switch_to_open_root(&path, cx) {
            return;
        }
        match Worktree::with_host(host, &path) {
            Ok(worktree) => {
                let task_space = TaskSpace::for_worktree(&worktree, branch.as_deref());
                self.add_worktree_to_rail(worktree, task_space, branch, cx);
            }
            Err(error) => {
                self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx)
            }
        }
    }

    /// If `root` is already on the rail, queue a switch and return true.
    fn switch_to_open_root(&mut self, root: &Path, cx: &mut Context<Self>) -> bool {
        let Some(index) = self
            .project_sessions
            .projects
            .iter()
            .position(|slot| slot.worktree.root() == root)
        else {
            return false;
        };
        self.queue_shell_effect(ShellEffect::SwitchProject(index));
        cx.notify();
        true
    }

    /// Make the opened worktree a rail slot (the second half of `open_folder_in_rail`; the host query
    /// is already done, so this runs entirely on the UI thread).
    pub(super) fn add_worktree_to_rail(
        &mut self,
        worktree: Worktree,
        mut task_space_preview: TaskSpace,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // A worktree opened via Fleet's "Import" becomes a Task regardless of its branch name (O21).
        let canonical =
            |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let root = canonical(worktree.root());
        let adopted = self
            .chrome
            .adopt_as_task
            .iter()
            .find(|path| canonical(path) == root)
            .cloned();
        if let Some(path) = &adopted {
            self.chrome.adopt_as_task.remove(path);
            task_space_preview.kind = SpaceKind::Task;
            if task_space_preview.base_oid.is_none() {
                task_space_preview.base_oid = task_space_preview.head_oid.clone();
            }
        }
        let identity = read_project_identity(worktree.root());
        // Color model (user-confirmed 2026-07-24): **one color per workspace (repository), one color per thread (ACP)**.
        // Task worktrees inherit the parent repository's color (no per-worktree color change = preserve orientation).
        let inherited = (!task_space_preview.is_integration())
            .then(|| {
                self.project_sessions
                    .projects
                    .iter()
                    .find(|slot| {
                        slot.task_space.repository_id == task_space_preview.repository_id
                            && slot.task_space.is_integration()
                    })
                    .map(|slot| slot.color)
            })
            .flatten();
        // Priority: parent's color (Task worktree) > `.mycoder` > color baked into the DB > unused palette color.
        let color = inherited.unwrap_or(match identity.color {
            Some(color) if !self.color_in_use(color) => color,
            _ => self
                .stored_project_color(&worktree)
                .unwrap_or_else(|| self.next_free_color()),
        });
        let worktree = Rc::new(worktree);
        let name: SharedString = worktree.name().into();
        let seed = SessionSeed {
            task_space: &task_space_preview,
            name: &name,
            color,
            worktree: &worktree,
        };
        let session = Self::create_project_session(
            Some(seed),
            self.theme.clone(),
            self.explorer_mode(cx),
            self.persistence.storage.clone(),
            cx,
        );
        let mut slot = ProjectSlot {
            task_space: task_space_preview,
            name,
            branch: None,
            color,
            identity_color: identity.color,
            worktree,
            explorer: ExplorerProject::default(),
            open_files: Vec::new(),
            active_file: 0,
            pinned_files: Vec::new(),
            icon: identity.icon,
            icon_image: identity.icon_image,
            worktree_branch: branch,
            session,
        };
        slot.refresh();
        let index = self.project_sessions.projects.len();
        self.project_sessions.projects.push(slot);
        // An empty rail's standalone shell session is replaced by the first real slot.
        if self.project_sessions.standalone.take().is_some() {
            self.forget_session(&SessionTarget::Standalone);
        }
        // Bake the chosen color into the DB (so it stays the same on reopen and does not depend on ordering).
        self.persist_project_color(index);
        if adopted.is_some() {
            // Keep it in the ledger as a Task (so a restart does not misidentify it by branch name and fold it back into the integration target).
            self.make_task_space(index, cx);
        }
        // More worktrees on the rail = re-read Fleet's worktree list (O21, so a just-created worktree is not
        // mistaken for a deleted one).
        self.forget_fleet_worktrees();
        self.update_agent_destination_for(index, cx);
        self.sync_agent_on_screen(cx);
        // `switch_project` needs a window (none via subscribe), so process it on the next render.
        self.queue_shell_effect(ShellEffect::SwitchProject(index));
        cx.notify();
    }

    /// Whether this color is already used by any rail slot (for collision detection, with a small tolerance).
    pub(crate) fn color_in_use(&self, color: Hsla) -> bool {
        self.project_sessions
            .projects
            .iter()
            .any(|slot| colors_close(slot.color, color))
    }

    /// An unused palette color for the rail (or cycle by slot count if none). Avoids duplicate colors to preserve orientation.
    pub(crate) fn next_free_color(&self) -> Hsla {
        (0..theme_core::IDENTITY_PALETTE_HEXES.len())
            .map(project_color)
            .find(|color| !self.color_in_use(*color))
            .unwrap_or_else(|| project_color(self.project_sessions.projects.len()))
    }

    // ── rail item right-click menu (M10-2) ──

    /// Open a rail item's right-click menu (color swatches + New Window / Remove / delete worktree or branch).
    pub(crate) fn open_rail_menu(
        &mut self,
        index: usize,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.color_picker = None;
        self.overlays.rail_menu = Some(RailMenuState {
            project_index: index,
            position,
        });
        cx.notify();
    }

    pub(crate) fn close_rail_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.rail_menu.take().is_some() {
            cx.notify();
        }
    }

    /// **Remove a slot from the rail** (display only; disk, branch, and worktree are untouched, the safe side).
    /// If the active slot is removed, rebind the view to a neighbouring slot. The last slot is kept.
    pub(crate) fn remove_project_slot(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlays.rail_menu = None;
        // Fewer worktrees on the rail = re-read Fleet's worktree list (O21).
        self.forget_fleet_worktrees();
        if self.project_sessions.projects.len() <= 1 {
            self.push_toast(
                SharedString::from(i18n::t!("rail.cannot_remove_last")),
                self.accent(),
                cx,
            );
            cx.notify();
            return;
        }
        if index >= self.project_sessions.projects.len() {
            return;
        }
        let was_active = index == self.project_sessions.active;
        let removed = self.project_sessions.projects[index].task_space.id.clone();
        self.project_sessions.projects.remove(index);
        self.forget_session(&SessionTarget::Slot(removed));
        // Compact the active index (later elements shift one position back; the logic is tested as a pure function).
        self.project_sessions.active = active_index_after_removal(
            self.project_sessions.active,
            index,
            self.project_sessions.projects.len(),
        );
        if was_active {
            // The active slot was removed → rebind to the new active slot's views (tabs / LSP / terminal / git / watchers).
            self.load_active_slot(window, cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    /// Common path for deleting a worktree (and optionally its branch) and removing it from the rail. Runs git in the background and removes the slot on completion.
    /// `git worktree remove` cannot run from inside the target tree, so run it from the main worktree's directory.
    pub(crate) fn delete_slot_worktree_impl(
        &mut self,
        index: usize,
        also_branch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlays.rail_menu = None;
        self.chrome.fleet_cell_menu = None;
        // Stop any agents running there before deletion (to prevent writes to the worktree during removal).
        if let Some(session) = self.project_sessions.session(index) {
            for panel in &session.fleet_agents {
                panel.update(cx, |panel, cx| panel.cancel_all_turns(cx));
            }
        }
        // Deleting the last worktree on the rail would leave an empty rail after destroying data on disk → refuse up front (safe side).
        if self.project_sessions.projects.len() <= 1 {
            self.push_toast(
                SharedString::from(i18n::t!("rail.cannot_remove_last")),
                self.accent(),
                cx,
            );
            cx.notify();
            return;
        }
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let host = slot.worktree.host().clone();
        let target = slot.worktree.root().to_path_buf();
        let branch = slot.worktree_branch.clone();
        let Some(git_panel) = self
            .project_sessions
            .session(index)
            .map(|session| session.git_panel.clone())
        else {
            return;
        };
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        let target_for_id = target.clone();
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Run remove from the main worktree's directory (the first entry in the list, not the target).
                    let main = project::git_worktrees_on(host.as_ref(), &target)
                        .into_iter()
                        .map(|worktree| worktree.path)
                        .find(|path| *path != target)
                        .ok_or_else(|| {
                            anyhow::anyhow!(i18n::t!("explorer.main_worktree_undeletable"))
                        })?;
                    project::remove_worktree_on(host.as_ref(), &main, &target, true)?;
                    if also_branch {
                        if let Some(branch) = branch.as_deref() {
                            project::delete_branch_on(host.as_ref(), &main, branch, true)?;
                        }
                    }
                    Ok::<(Option<String>, bool), anyhow::Error>((branch, also_branch))
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok((branch, also_branch)) => {
                        let message = if also_branch {
                            i18n::t!("git.branch_deleted", "branch" => branch.unwrap_or_default())
                        } else {
                            i18n::t!("git.worktree_removed")
                        };
                        workspace.push_toast(SharedString::from(message), workspace.accent(), cx);
                        if let Some(index) = workspace
                            .project_sessions
                            .projects
                            .iter()
                            .position(|slot| slot.worktree.root() == target_for_id.as_path())
                        {
                            // Remove the deleted TaskSpace's cell from the Fleet grid too (no ghost cells).
                            let space = workspace.project_sessions.projects[index]
                                .task_space
                                .id
                                .clone();
                            workspace.remove_fleet_cells_for(&space);
                            // Also close that Task's Captain decomposition proposal rows (so "Retry" does not recreate a deleted Task, R09).
                            workspace.close_proposal_rows_for_task(&space, &target_for_id, cx);
                            workspace.remove_project_slot(index, window, cx);
                        }
                    }
                    Err(error) => workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_folder_as_window(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        cx.notify();
        let Some(host) = self
            .active_worktree()
            .map(|worktree| worktree.host().clone())
        else {
            self.open_source_as_window(ProjectSource::local(path), cx);
            return;
        };
        match host.host_for_project(&path) {
            Ok(host) => self.open_source_as_window(ProjectSource::new(host, path), cx),
            Err(error) => eprintln!("cannot open another project: {error:#}"),
        }
    }

    /// Open a directory as a project on **this window's rail** (the "Open Here" action while browsing).
    /// No new window is created (use "Open in New Window" if needed, the counterpart of `open_folder_as_window`).
    /// Also record in "Recent".
    pub(crate) fn open_dir_in_rail(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.hide_context_menu(cx);
        cx.notify();
        let current = self
            .active_worktree()
            .map(|worktree| worktree.host().clone())
            .unwrap_or_else(host::LocalHost::shared);
        match current.host_for_project(&path) {
            Ok(host) => {
                self.record_recent_project(host.as_ref(), &path, cx);
                self.open_folder_in_rail(host, path, None, cx);
            }
            Err(error) => {
                self.push_toast(SharedString::from(format!("{error:#}")), self.accent(), cx)
            }
        }
    }

    /// Open a ProjectSource in a new window.
    pub(crate) fn open_source_as_window(&mut self, source: ProjectSource, cx: &mut Context<Self>) {
        self.open_source_as_window_at(source, None, cx);
    }

    /// `origin` = the new window's screen coordinates (the drop position of a simulated tear-off, M13). `None` means centered.
    pub(crate) fn open_source_as_window_at(
        &mut self,
        source: ProjectSource,
        origin: Option<gpui::Point<gpui::Pixels>>,
        cx: &mut Context<Self>,
    ) {
        // The new window receives the pre-override theme and applies the overrides itself.
        let theme = self.theme_base.clone();
        let storage = self.persistence.storage.clone();
        let bounds = match origin {
            Some(origin) => Bounds::new(origin, size(px(1280.0), px(800.0))),
            None => Bounds::centered(None, size(px(1280.0), px(800.0)), cx),
        };
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("mycoder".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(13.0), px(10.0))),
                }),
                is_movable: crate::WINDOW_IS_MOVABLE,
                ..Default::default()
            },
            move |window, cx| {
                // The new window shares the DB and writes only its own row (new window id), marking it closed on exit.
                let persistence = Some(WindowPersistence {
                    window_id: storage
                        .as_ref()
                        .map(|_| crate::persistence::new_window_session_id()),
                    storage,
                });
                if let Some(persistence) = &persistence {
                    crate::persistence::install_window_close_hook(window, cx, persistence);
                }
                cx.new(|cx| {
                    Workspace::new_sources(vec![source.clone()], theme.clone(), persistence, cx)
                })
            },
        );
        // gpui-fast: open_window returns a Task (dropping it would cancel the open), so run it to
        // completion in the background and keep the old error log.
        cx.spawn(async move |_this, _cx| {
            if let Err(error) = opened.await {
                eprintln!("cannot open a new window: {error}");
            }
        })
        .detach();
    }

    /// Copy a path to the clipboard. Since nothing appears to happen, echo the copied value in a toast.
    pub(crate) fn copy_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let text = path.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.hide_context_menu(cx);
        let color = self.accent();
        self.push_toast(
            i18n::t!("explorer.copied_path", "path" => text).into(),
            color,
            cx,
        );
    }

    /// Select `path` in the active project's Explorer (when a folder in the tree is clicked).
    pub(crate) fn select_explorer_entry(&mut self, path: PathBuf) {
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.selected = Some(path);
        }
    }

    /// Reveal `path` in the active project's Explorer without taking keyboard focus: select it,
    /// expand its ancestor folders (tree) or enter its folder (columns / icons), and scroll the tree
    /// to the row. Called when a file is opened or its tab is selected, so the sidebar follows the editor.
    /// No-op in Chat, outside the project root, or when no project is open.
    pub(crate) fn reveal_in_explorer(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(slot) = self.active_slot() else {
            return;
        };
        let root = slot.worktree.root().to_path_buf();
        if path == root.as_path() || !path.starts_with(&root) {
            return; // not a row in this project's Explorer
        }
        let view = self.explorer_mode(cx);
        let naming = self.explorer_naming(cx);
        let active = self.project_sessions.active;
        let Some(slot) = self.project_sessions.slot_mut(active) else {
            return;
        };
        let changed = match view {
            ExplorerView::Tree => slot.explorer.reveal_in_tree(&root, path),
            ExplorerView::Columns | ExplorerView::Icons => {
                slot.explorer.reveal_in_folder(&root, path)
            }
        };
        if changed {
            self.refresh_active_explorer(cx);
        }
        if view != ExplorerView::Tree {
            cx.notify();
            return;
        }
        let naming = naming.as_ref().map(ExplorerNaming::placement);
        let mut index = self
            .active_slot()
            .and_then(|slot| slot.explorer.display_index_of(path, naming, &root));
        if index.is_none() {
            // The cache may be stale (a tool created the file while watching missed it): refresh once.
            self.refresh_active_explorer(cx);
            index = self
                .active_slot()
                .and_then(|slot| slot.explorer.display_index_of(path, naming, &root));
        }
        if let Some(index) = index {
            self.chrome
                .explorer_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// A file was clicked in the Explorer (common to tree / column / icon views). First click = preview tab,
    /// double-click = the OS's default app (same habit as Finder, user request 2026-09-30;
    /// the first click also opens it in mycoder).
    pub(crate) fn click_explorer_file(
        &mut self,
        path: PathBuf,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match explorer_file_click(click_count) {
            ExplorerFileClick::Preview => {
                self.chrome.explorer_clicked_file = Some(path.clone());
                self.open_file_preview(path, window, cx);
            }
            ExplorerFileClick::DefaultApp => self.open_with_default_app(&path, cx),
            ExplorerFileClick::Keep => self.open_file(path, window, cx),
        }
    }

    /// Show in Finder (open the parent folder and select the item, local only).
    pub(crate) fn reveal_in_finder(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(error) = project::reveal_in_finder_local(path) {
            eprintln!("failed to show in Finder: {error:#}");
        }
        self.hide_context_menu(cx);
    }

    /// Open with the OS's default app (file = associated app, folder = Finder, local only).
    pub(crate) fn open_with_default_app(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(error) = project::open_with_default_app_local(path) {
            eprintln!("cannot open with the default app: {error:#}");
        }
        self.hide_context_menu(cx);
    }

    /// Record an interactively opened / selected file at the front of the active project's "Recently Opened" (⌘P, D19).
    pub(crate) fn note_recent_file(&mut self, path: &Path) {
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.note_opened(path);
        }
    }

    /// Open a file (interactive paths such as ⌘P, search jump, F12). **Loading happens on a background thread**.
    /// If it was open in a preview tab, turn it into a normal tab (reopening signals intent to use the file).
    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file_as(path, false, window, cx);
    }

    /// The body of [`Self::open_file`]. `preview` = open in a preview tab (single click in the Explorer,
    /// `open_file_preview`).
    pub(crate) fn open_file_as(
        &mut self,
        path: PathBuf,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // When a file is opened interactively, the Settings home steps aside and AI full-screen collapses (this is not done in
        // `open_file_sync` during startup restore, so we do not break the gate that keeps Settings visible before onboarding).
        // If full-screen stays open, the center is the Agent and the opened tab is not visible.
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        self.note_recent_file(&path);
        // If already open, do not create a duplicate tab; switch to the existing one.
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            if !preview {
                self.keep_preview_tab(index, cx);
            }
            self.select_tab(index, window, cx);
            return;
        }
        if preview {
            self.active_session_mut().editor_area.pending_preview_tab = Some(path.clone());
        } else if self
            .active_session_mut()
            .editor_area
            .pending_preview_tab
            .as_ref()
            == Some(&path)
        {
            // Reopened normally while loading in preview = open as a normal tab.
            self.active_session_mut().editor_area.pending_preview_tab = None;
        }
        let Some(host) = self.active_host() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let read_path = path.clone();
        cx.spawn(async move |_workspace, cx| {
            let content = cx
                .background_executor()
                .spawn(async move { host.read_file(&read_path) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| match content {
                Ok(content) => {
                    workspace.open_loaded_file(path.clone(), content, window, cx);
                    workspace.reveal_in_explorer(&path, cx);
                }
                Err(error) => eprintln!("cannot open the file: {error:#}"),
            });
        })
        .detach();
    }

    /// Open a file **synchronously** (only for `open_slot_files` during startup restore / rail or branch switching).
    /// Interactive paths use [`Self::open_file`] (background loading). The synchronous version is kept to preserve tab order.
    pub(crate) fn open_file_sync(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            self.select_tab(index, window, cx);
            return;
        }
        let Some(host) = self.active_host() else {
            return;
        };
        let content = match host.read_file(&path) {
            Ok(content) => content,
            Err(error) => {
                eprintln!("cannot open the file: {error:#}");
                return;
            }
        };
        self.open_loaded_file(path, content, window, cx);
    }

    /// Open a file (switch to it if already open) and run `apply` on the **editor once it is open**.
    /// Since `open_file` loads in the background, "open then jump" uses this join point (avoiding a reveal into the old buffer).
    pub(crate) fn open_file_then(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut EditorView, &mut Context<EditorView>) + 'static,
    ) {
        self.note_recent_file(&path);
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            self.select_tab(index, window, cx);
            if let Some(editor) = self.active_editor() {
                editor.update(cx, |view, cx| apply(view, cx));
            }
            return;
        }
        let Some(host) = self.active_host() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let read_path = path.clone();
        cx.spawn(async move |_workspace, cx| {
            let content = cx
                .background_executor()
                .spawn(async move { host.read_file(&read_path) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| match content {
                Ok(content) => {
                    workspace.open_loaded_file(path.clone(), content, window, cx);
                    workspace.reveal_in_explorer(&path, cx);
                    if let Some(editor) = workspace.active_editor() {
                        editor.update(cx, |view, cx| apply(view, cx));
                    }
                }
                Err(error) => eprintln!("cannot open the file: {error:#}"),
            });
        })
        .detach();
    }

    /// Add a display-only tab (image / PDF) and make it active. It has no buffer or LSP, so
    /// the editor tab's subscriptions are unnecessary; only selection, git, and persistence updates are shared.
    fn push_display_only_tab(
        &mut self,
        path: PathBuf,
        content: TabContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = EditorTab {
            path: path.clone(),
            content,
            transient: false,
            pinned: false,
            preview: false,
        };
        let handle = tab.focus_handle(cx);
        window.focus(&handle, cx);
        // Opening a file = leaving the Agents tab (align ⌘W's target with what the center shows).
        self.select_surface(SurfaceSelection::Editor);
        self.active_session_mut().editor_area.tabs.push(tab);
        self.active_session_mut().editor_area.active_tab =
            self.active_session_mut().editor_area.tabs.len() - 1;
        // A new file tab appearing in the main pane = leaving the persistent Agents tab (the index is held by `active_tab`).
        self.select_surface(SurfaceSelection::Editor);
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.selected = Some(path);
        }
        self.sync_active_slot();
        self.refresh_git_status(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// Open a tab from already-loaded content (the join point of `open_file` / `open_file_sync`). If the file was to be opened in
    /// preview, make the new tab the preview and replace the previous one (O26).
    pub(crate) fn open_loaded_file(
        &mut self,
        path: PathBuf,
        content: host::FileContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let as_preview = self
            .active_session_mut()
            .editor_area
            .pending_preview_tab
            .as_ref()
            == Some(&path);
        if as_preview {
            self.active_session_mut().editor_area.pending_preview_tab = None;
        }
        let tab_count = self.active_session_mut().editor_area.tabs.len();
        self.open_loaded_tab(path.clone(), content, window, cx);
        if as_preview && self.active_session_mut().editor_area.tabs.len() == tab_count + 1 {
            self.settle_preview_tab(&path, window, cx);
        }
    }

    /// The body of [`Self::open_loaded_file`] (add one tab and make it active).
    fn open_loaded_tab(
        &mut self,
        path: PathBuf,
        content: host::FileContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // ⌘P's "Recently Opened" (D19). `open_file` has already moved interactively opened files to the front, so
        // here we only append the ones reopened at startup restore or project switch to the older end.
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.note_reopened(&path);
        }
        // If the same file was opened while loading, just switch to it.
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            self.select_tab(index, window, cx);
            return;
        }
        // A new tab becoming active means the ⌘F bar and hover are collapsed.
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        let Some(host) = self.active_host() else {
            return;
        };
        // Images open as image tabs without creating a text buffer (no editing, saving, or LSP).
        if image_view::is_image_path(&path) {
            let theme = self.theme.clone();
            let view = cx.new(|cx| ImageView::new(&path, content.bytes, theme, cx));
            self.push_display_only_tab(path, TabContent::Image(view), window, cx);
            return;
        }
        // PDFs have no in-app viewer; hand the file to the system handler and open no tab.
        if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            project::open_with_default_app_local(&path)
                .unwrap_or_else(|error| eprintln!("cannot open the PDF: {error:#}"));
            return;
        }
        let buffer = match Buffer::from_content(host.clone(), &path, content) {
            Ok(buffer) => buffer,
            Err(error) => {
                eprintln!("cannot open the file: {error:#}");
                return;
            }
        };
        let theme = self.theme.clone();
        // In projects this is the project color; in Chat it is the current chat's thread color (`accent()`).
        let accent = self.accent();
        let editor = cx.new(|cx| EditorView::new(buffer, theme, accent, cx));
        // Apply settings (M10-13): font_size / tab_size / soft_wrap (live changes via `observe_global`).
        {
            let current = settings::get(cx);
            let soft_wrap = current.soft_wrap || std::env::var_os("MYCODER_SOFT_WRAP").is_some();
            let (font_size, tab_size) = (current.font_size, current.tab_size);
            editor.update(cx, |view, cx| {
                view.set_typography(font_size, tab_size, cx);
                view.set_soft_wrap(soft_wrap, cx);
            });
        }

        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        // Subscribe to change watching (redraw + LSP didChange), committed input (completion auto-trigger), and hover dwell. Held per tab.
        let observation = cx.observe(&editor, Self::on_editor_changed);
        let input_subscription = cx.subscribe_in(&editor, window, Self::on_editor_typed);
        let hover_subscription = cx.subscribe_in(&editor, window, Self::on_editor_hover);
        let link_subscription = cx.subscribe_in(&editor, window, Self::on_preview_link);
        let blur_subscription = self.auto_save_on_blur(&editor, window, cx);
        self.active_session_mut().editor_area.tabs.push(EditorTab {
            path: path.clone(),
            content: TabContent::Editor {
                editor,
                _observation: observation,
                _input_subscription: input_subscription,
                _hover_subscription: hover_subscription,
                _link_subscription: link_subscription,
                _blur_subscription: blur_subscription,
            },
            transient: false,
            pinned: false,
            preview: false,
        });
        self.active_session_mut().editor_area.active_tab =
            self.active_session_mut().editor_area.tabs.len() - 1;
        // Opening a file = moving off the Agents surface. Without this, the new tab stays hidden.
        self.select_surface(SurfaceSelection::Editor);

        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.selected = Some(path.clone());
        }
        self.sync_active_slot();
        self.refresh_git_status(cx);
        // LSP: if a server exists for this extension, start it and send didOpen (immediate didOpen if already initialized).
        let has_language_server = self
            .active_editor()
            .and_then(|editor| {
                let view = editor.read(cx);
                view.buffer()
                    .path()
                    .map(|path| language_server_for(path).is_some())
            })
            .unwrap_or(false);
        if has_language_server {
            self.ensure_lsp(cx);
            if self.active_session_mut().editor_area.lsp_initialized {
                self.lsp_did_open_active(cx);
            }
            // If there are known diagnostics, apply them immediately.
            self.push_active_diagnostics(cx);
        }
        // Development: MYCODER_SPLIT=1 captures with the right split pane open.
        if self.active_session_mut().editor_area.split_editor.is_none()
            && std::env::var_os("MYCODER_SPLIT").is_some()
        {
            self.toggle_split(&SplitRight, window, cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    /// Manual Explorer refresh (the ↻ at the right end of the header). Applies the same updates as watch (`handle_watch_events`)
    /// to the whole active project: rebuild the tree + git colors + gutter diff in the active editor.
    pub(crate) fn refresh_explorer(&mut self, cx: &mut Context<Self>) {
        let active = self.project_sessions.active;
        self.refresh_explorer_for(active, cx);
        self.refresh_git_status_for(active, cx);
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.refresh_diff(cx));
        }
        cx.notify();
    }

    /// This window's DB row id (`None` for non-persisted windows). Used for the set of open windows at ⌘Q.
    pub fn window_session_id(&self) -> Option<String> {
        self.persistence
            .session_writer
            .as_ref()
            .map(|writer| writer.window_id().to_string())
    }

    /// Mark this window as closed by the user in its DB row (so it is not restored on next launch).
    /// OS-driven closes call `install_window_close_hook`; our custom title bar's × calls this directly.
    ///
    /// Once marked closed, this window can no longer write, so **flush the current tab list before** marking it
    /// (discarding queued writes would resurrect a just-closed tab on the next launch).
    pub(crate) fn mark_window_closed(&mut self) {
        self.sync_active_slot();
        let payload = encode_window_session(&self.persisted_state());
        if let Some(writer) = self.persistence.session_writer.as_ref() {
            writer.close(payload);
        }
    }

    /// Write this window's session (project list and each project's tab list) to its DB row.
    /// `WindowSessionWriter` coalesces writes in the background (so the UI thread never waits on the DB, with ordering guaranteed).
    pub(crate) fn save_state(&self, cx: &App) {
        let Some(writer) = self.persistence.session_writer.as_ref() else {
            return;
        };
        let Some(payload) = encode_window_session(&self.persisted_state()) else {
            return;
        };
        writer.save(payload, cx.background_executor());
    }

    pub(crate) fn persisted_state(&self) -> PersistedState {
        PersistedState {
            projects: self
                .project_sessions
                .projects
                .iter()
                .map(|slot| PersistedProject {
                    root: slot.worktree.root().to_path_buf(),
                    open_files: slot.open_files.clone(),
                    active_file: slot.active_file,
                    pinned_files: slot.pinned_files.clone(),
                })
                .collect(),
            active: self.project_sessions.active,
            fleet_mode: self.chrome.fleet_mode,
            chat_mode: self.chat_mode(),
            chat_active: self.chrome.chat_shown.clone(),
            left_dock_width: self.chrome.explorer_width,
            stage_pinned: self
                .chrome
                .stage_pinned
                .iter()
                .map(|space| space.as_str().to_string())
                .collect(),
            stage_columns: self.chrome.stage_columns,
            selected_surface_agent: self
                .project_sessions
                .active_session()
                .selected_surface
                .is_agent(),
        }
    }

    /// Restore "surface" state (Fleet / Chat and left dock width) from the window session payload. The project list and tab lists
    /// are restored at startup via another path (`SavedProject`), so this is the remaining counterpart of [`Self::persisted_state`].
    pub fn restore_window_state(&mut self, payload: &str, cx: &mut Context<Self>) {
        let Ok(saved) = serde_json::from_str::<PersistedState>(payload) else {
            return;
        };
        self.chrome.fleet_mode = saved.fleet_mode && !saved.chat_mode;
        // Entering Chat needs a window (to refocus), so process this on the next render.
        self.set_pending_chat_mode(saved.chat_mode);
        self.chrome.chat_restore = saved.chat_active;
        if saved.left_dock_width >= 160.0 {
            self.chrome.explorer_width = saved.left_dock_width.min(720.0);
        }
        self.chrome.show_herd |= saved.fleet_mode;
        // The stage's pins and column count (O21). Pins for deleted Tasks are skipped when the stage is shown.
        self.chrome.stage_pinned = saved
            .stage_pinned
            .into_iter()
            .take(3)
            .map(SpaceId)
            .collect();
        if (1..=3).contains(&saved.stage_columns) {
            self.chrome.stage_columns = saved.stage_columns;
        }
        // Also preserve the selected surface (A6/A30). At startup `restore_open_file` → `open_slot_files` →
        // `select_tab` runs first and moves to the Editor, so restore the saved value here. With no tabs,
        // `select_surface` normalizes the Editor to the Agent surface, so the surface never disappears.
        // `selected_surface` is the source of truth and `agent_active` is derived from it (they never diverge).
        self.select_surface(if saved.selected_surface_agent {
            SurfaceSelection::Agent
        } else {
            SurfaceSelection::Editor
        });
        cx.notify();
    }

    /// Just before exit, do not leave this to a background task: synchronously save the current Workspace and tab lists to the DB.
    pub(crate) fn flush_window_session_for_quit(&mut self) {
        self.sync_active_slot();
        let Some(payload) = encode_window_session(&self.persisted_state()) else {
            return;
        };
        if let Some(writer) = self.persistence.session_writer.as_ref() {
            writer.flush_for_quit(payload);
        }
    }

    // ── overlays (Picker) ──

    // ⌘P file finder. All file enumeration happens in the background (walking a large repo must not block the UI).
}

/// The name shown in a toast (the last path component).
fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// The toast shown after an undo (what was restored).
fn undo_done_message(step: &[FileOperation]) -> String {
    match step {
        [FileOperation::Created { path }] => {
            i18n::t!("explorer.undid_create", "name" => file_label(path))
        }
        [FileOperation::Moved { from, .. }] => {
            i18n::t!("explorer.undid_move", "name" => file_label(from))
        }
        [FileOperation::Trashed { original, .. }] => {
            i18n::t!("explorer.undid_trash", "name" => file_label(original))
        }
        _ => i18n::t!("explorer.undid_many", "n" => step.len()),
    }
}

/// The toast shown when an undo fails (why it could not be undone).
fn undo_error_message(error: &UndoError) -> String {
    match error {
        UndoError::TrashLocationUnknown { original } => {
            i18n::t!("explorer.undo_trash_unknown", "name" => file_label(original))
        }
        UndoError::MissingFromTrash { original } => {
            i18n::t!("explorer.undo_not_in_trash", "name" => file_label(original))
        }
        UndoError::DestinationExists { path } => {
            i18n::t!("explorer.undo_exists", "name" => file_label(path))
        }
        UndoError::SourceMissing { path } => {
            i18n::t!("explorer.undo_missing", "name" => file_label(path))
        }
        UndoError::Io(error) => i18n::t!("explorer.undo_failed", "error" => format!("{error:#}")),
    }
}

/// How to open a file clicked in the Explorer ([`Workspace::click_explorer_file`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExplorerFileClick {
    /// A preview tab (O26).
    Preview,
    /// The OS's default app (same habit as Finder).
    DefaultApp,
    /// A normal tab (remove preview status).
    Keep,
}

/// Decide how to open from the click count. First click = preview, double-click = default app.
/// Third click and later = normal tab (so repeated clicks do not stack apps).
fn explorer_file_click(click_count: usize) -> ExplorerFileClick {
    match click_count {
        0 | 1 => ExplorerFileClick::Preview,
        2 => ExplorerFileClick::DefaultApp,
        _ => ExplorerFileClick::Keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_opens_the_default_app() {
        assert_eq!(explorer_file_click(1), ExplorerFileClick::Preview);
        assert_eq!(explorer_file_click(2), ExplorerFileClick::DefaultApp);
        assert_eq!(
            explorer_file_click(3),
            ExplorerFileClick::Keep,
            "do not stack apps on repeated clicks"
        );
    }

    /// ⌥⌘C: when the Explorer has focus or right after a file was clicked, copy the selected item's path
    /// (like Finder). After typing in the editor, keep the usual `path:line`.
    #[gpui::test]
    fn copy_path_key_copies_what_you_last_clicked(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_copy_path_key_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("remove the previous temp directory");
        }
        let project = root.join("project");
        std::fs::create_dir_all(project.join("notes")).expect("temp project");
        std::fs::write(project.join("a.txt"), "hello\n").expect("a.txt");
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("can load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        draw(cx);
        // Worktree normalizes root (/var → /private/var), so build it from what is open.
        let canonical_root = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_worktree()
                .map(|worktree| worktree.root().to_path_buf())
                .expect("a project is open")
        });
        let clipboard = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_window, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };

        // ① After clicking a folder (focus is on the Explorer).
        let folder = canonical_root.join("notes");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select_explorer_entry(folder.clone());
            workspace.focus_explorer(window, cx);
        });
        draw(cx);
        cx.simulate_keystrokes("cmd-alt-c");
        assert_eq!(clipboard(cx), Some(folder.display().to_string()));

        // ② Right after clicking a file (focus has moved to the opened editor), still that file's path.
        let file = canonical_root.join("a.txt");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.click_explorer_file(file.clone(), 1, window, cx);
        });
        draw(cx);
        cx.simulate_keystrokes("cmd-alt-c");
        assert_eq!(clipboard(cx), Some(file.display().to_string()));

        // ③ After typing in the editor, the usual `path:line`.
        cx.simulate_input("x");
        draw(cx);
        cx.simulate_keystrokes("cmd-alt-c");
        assert_eq!(clipboard(cx).as_deref(), Some("a.txt:1"));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A window with an empty project (a temp directory named `name`). Watching is stopped and it has been drawn once.
    fn open_empty_project<'a>(
        name: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        PathBuf,
        PathBuf,
        Entity<Workspace>,
        &'a mut gpui::VisualTestContext,
    ) {
        let root = std::env::temp_dir().join(format!("{name}_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("remove the previous temp directory");
        }
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("empty project");
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("can load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        draw_explorer(cx);
        // Worktree normalizes root (/var → /private/var), so build it from what is open.
        let canonical_root = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_worktree()
                .map(|worktree| worktree.root().to_path_buf())
                .expect("a project is open")
        });
        (root, canonical_root, workspace, cx)
    }

    fn draw_explorer(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// A window with one project containing `files` (relative paths), watching stopped, drawn once.
    fn open_project_with_files<'a>(
        name: &str,
        files: &[&str],
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        PathBuf,
        PathBuf,
        Entity<Workspace>,
        &'a mut gpui::VisualTestContext,
    ) {
        let root = std::env::temp_dir().join(format!("{name}_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("remove the previous temp directory");
        }
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("temp project");
        for file in files {
            let path = project.join(file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("parent folder");
            }
            std::fs::write(&path, format!("{file}\n")).expect("file");
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("can load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        draw_explorer(cx);
        // Worktree normalizes the root (/var → /private/var), so build paths from what is open.
        let canonical_root = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_worktree()
                .map(|worktree| worktree.root().to_path_buf())
                .expect("a project is open")
        });
        (root, canonical_root, workspace, cx)
    }

    /// Opening a file from elsewhere (picker, search, agent link) reveals it: ancestor folders
    /// expand, the row is selected, and the editor keeps focus (the Explorer does not take it).
    #[gpui::test]
    fn opening_a_file_reveals_it_in_the_tree(cx: &mut gpui::TestAppContext) {
        let (root, canonical_root, workspace, cx) = open_project_with_files(
            "mycoder_explorer_reveal",
            &["src/nested/main.rs", "docs/readme.md"],
            cx,
        );
        let file = canonical_root.join("src/nested/main.rs");
        let start = workspace.read_with(cx, |workspace, _cx| {
            let slot = workspace.active_slot().expect("a project is open");
            (
                slot.explorer.selected.clone(),
                slot.explorer.expanded.clone(),
            )
        });
        assert_eq!(start.0, None);
        assert!(start.1.is_empty(), "folders start collapsed");

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file(file.clone(), window, cx);
        });
        draw_explorer(cx);

        let (selected, expanded, index) = workspace.read_with(cx, |workspace, _cx| {
            let slot = workspace.active_slot().expect("a project is open");
            let index = slot
                .explorer
                .display_index_of(&file, None, slot.worktree.root());
            (
                slot.explorer.selected.clone(),
                slot.explorer.expanded.clone(),
                index,
            )
        });
        assert_eq!(selected.as_deref(), Some(file.as_path()));
        assert!(expanded.contains(&canonical_root.join("src")));
        assert!(expanded.contains(&canonical_root.join("src/nested")));
        assert!(
            !expanded.contains(&canonical_root.join("docs")),
            "only the opened file's ancestors expand"
        );
        let index = index.expect("the opened file is a tree row");
        workspace.read_with(cx, |workspace, _cx| {
            let slot = workspace.active_slot().expect("a project is open");
            assert_eq!(slot.explorer.rows[index].path, file);
        });
        let (explorer_focused, editor_focused) =
            workspace.update_in(cx, |workspace, window, cx| {
                (
                    workspace.chrome.explorer_focus.is_focused(window),
                    workspace
                        .active_editor()
                        .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window)),
                )
            });
        assert!(
            !explorer_focused,
            "the Explorer must not steal keyboard focus"
        );
        assert!(editor_focused, "typing continues in the opened file");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Selecting an already-open tab re-expands its folders (if the user collapsed them) and selects it.
    #[gpui::test]
    fn switching_tabs_reveals_the_selected_file(cx: &mut gpui::TestAppContext) {
        let (root, canonical_root, workspace, cx) = open_project_with_files(
            "mycoder_explorer_tab_reveal",
            &["src/main.rs", "docs/readme.md"],
            cx,
        );
        let main = canonical_root.join("src/main.rs");
        let readme = canonical_root.join("docs/readme.md");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file(main.clone(), window, cx);
        });
        draw_explorer(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file(readme.clone(), window, cx);
        });
        draw_explorer(cx);
        // Collapse src behind the editor's back, then switch back to the first tab.
        workspace.update_in(cx, |workspace, window, cx| {
            let src = canonical_root.join("src");
            let active = workspace.project_sessions.active;
            if let Some(slot) = workspace.project_sessions.slot_mut(active) {
                slot.explorer.expanded.remove(&src);
            }
            workspace.refresh_active_explorer(cx);
            workspace.select_tab(0, window, cx);
        });
        draw_explorer(cx);

        let (selected, expanded) = workspace.read_with(cx, |workspace, _cx| {
            let slot = workspace.active_slot().expect("a project is open");
            (
                slot.explorer.selected.clone(),
                slot.explorer.expanded.clone(),
            )
        });
        assert_eq!(selected.as_deref(), Some(main.as_path()));
        assert!(
            expanded.contains(&canonical_root.join("src")),
            "switching to the tab re-expands its folder"
        );
        assert!(expanded.contains(&canonical_root.join("docs")));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Restoring several tabs reveals only the active file's folders, not every restored tab's.
    #[gpui::test]
    fn restoring_tabs_expands_only_the_active_file(cx: &mut gpui::TestAppContext) {
        let (root, canonical_root, workspace, cx) = open_project_with_files(
            "mycoder_explorer_restore_reveal",
            &["src/main.rs", "docs/readme.md", "tests/it.rs"],
            cx,
        );
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.restore_open_file(
                &[RestoredTabs {
                    files: vec![
                        canonical_root.join("src/main.rs"),
                        canonical_root.join("docs/readme.md"),
                        canonical_root.join("tests/it.rs"),
                    ],
                    active: 1,
                    pinned: Vec::new(),
                }],
                window,
                cx,
            );
        });
        draw_explorer(cx);

        let (selected, expanded) = workspace.read_with(cx, |workspace, _cx| {
            let slot = workspace.active_slot().expect("a project is open");
            (
                slot.explorer.selected.clone(),
                slot.explorer.expanded.clone(),
            )
        });
        assert_eq!(
            selected.as_deref(),
            Some(canonical_root.join("docs/readme.md").as_path())
        );
        assert!(expanded.contains(&canonical_root.join("docs")));
        assert!(
            !expanded.contains(&canonical_root.join("src")),
            "a restored background tab does not expand the tree"
        );
        assert!(!expanded.contains(&canonical_root.join("tests")));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn right_click(position: Point<gpui::Pixels>, cx: &mut gpui::VisualTestContext) {
        cx.simulate_mouse_down(position, MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(position, MouseButton::Right, gpui::Modifiers::none());
        draw_explorer(cx);
    }

    /// The open right-click menu's (target, whether it is the margin menu).
    fn open_menu(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<(PathBuf, bool)> {
        workspace.read_with(cx, |workspace, cx| {
            workspace
                .explorer_context_menu(cx)
                .map(|menu| (menu.path, menu.background))
        })
    }

    /// Click "New Folder" in the menu with the mouse, type `name`, and press ⏎ (the input must have focus).
    fn create_folder_from_menu(
        workspace: &Entity<Workspace>,
        name: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        let item = cx
            .debug_bounds("ctx-new-dir")
            .expect("the menu shows \"New Folder\"");
        cx.simulate_click(item.center(), gpui::Modifiers::none());
        draw_explorer(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.explorer_context_menu(cx).is_none(),
                "clicking an item closes the menu"
            );
            let naming = workspace
                .explorer_naming(cx)
                .expect("naming input has started");
            assert_eq!(naming.kind, NamingKind::NewDir);
            assert!(
                naming.focus.is_focused(window),
                "the input is not focused, so the typed name will not be entered"
            );
        });
        cx.simulate_input(name);
        cx.simulate_keystrokes("enter");
        draw_explorer(cx);
    }

    /// Even for an empty folder (no rows), right-clicking the tree margin shows the root menu, letting you
    /// go from "New Folder" to typing a name and pressing ⏎ with the mouse alone (user request, 2026-10-05). Right-clicking a row
    /// still shows the row's menu (not overwritten by the outer margin's menu).
    #[gpui::test]
    fn right_clicking_the_blank_of_an_empty_tree_offers_new_folder(cx: &mut gpui::TestAppContext) {
        let (root, canonical_root, workspace, cx) =
            open_empty_project("mycoder_blank_menu_tree", cx);
        let has_rows = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_slot()
                .is_some_and(|slot| !slot.explorer.rows.is_empty())
        });
        assert!(!has_rows, "start from an empty folder");

        let blank = gpui::point(px(RAIL_WIDTH + 60.), px(TITLEBAR_HEIGHT + 200.));
        right_click(blank, cx);
        assert_eq!(
            open_menu(&workspace, cx),
            Some((canonical_root.clone(), true)),
            "right-clicking the margin shows the root menu"
        );
        let explorer_focused = workspace.update_in(cx, |workspace, window, _cx| {
            workspace.chrome.explorer_focus.is_focused(window)
        });
        assert!(explorer_focused, "right-click moves focus to the Explorer");
        for item in ["ctx-new-file", "ctx-reveal", "ctx-copy"] {
            assert!(
                cx.debug_bounds(item).is_some(),
                "the margin menu does not have {item}"
            );
        }
        for item in ["ctx-rename", "ctx-duplicate", "ctx-trash", "ctx-open-here"] {
            assert!(
                cx.debug_bounds(item).is_none(),
                "the margin menu shows an operation on the item itself: {item}"
            );
        }

        create_folder_from_menu(&workspace, "assets", cx);
        let assets = canonical_root.join("assets");
        assert!(assets.is_dir(), "a folder is created with the typed name");
        let rows = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_slot()
                .map(|slot| {
                    slot.explorer
                        .rows
                        .iter()
                        .map(|row| row.path.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        assert_eq!(
            rows,
            vec![assets.clone()],
            "the created folder appears in the tree"
        );

        // The margin is often clicked near the bottom. Even close to the window's lower edge, the menu is pushed back inside.
        let viewport = cx.update(|window, _cx| window.viewport_size());
        right_click(
            gpui::point(px(RAIL_WIDTH + 60.), viewport.height - px(80.)),
            cx,
        );
        assert_eq!(
            open_menu(&workspace, cx),
            Some((canonical_root.clone(), true))
        );
        let last_item = cx
            .debug_bounds("ctx-copy")
            .expect("the margin menu has \"Copy Path\"");
        assert!(
            last_item.bottom() <= viewport.height,
            "the menu is clipped at the window's bottom: {last_item:?} / {viewport:?}"
        );

        // Right-clicking a row shows the row's menu (not overwritten by the margin's).
        let first_row = gpui::point(
            px(RAIL_WIDTH + 60.),
            px(TITLEBAR_HEIGHT + 28. + ROW_HEIGHT / 2. + 2.),
        );
        right_click(first_row, cx);
        assert_eq!(open_menu(&workspace, cx), Some((assets.clone(), false)));

        // "Rename…" in the row's menu can also be clicked and typed into (menu clicks do not pass through).
        let rename = cx
            .debug_bounds("ctx-rename")
            .expect("the row menu has \"Rename…\"");
        cx.simulate_click(rename.center(), gpui::Modifiers::none());
        draw_explorer(cx);
        let rename_focused = workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .explorer_naming(cx)
                .is_some_and(|naming| naming.focus.is_focused(window))
        });
        assert!(rename_focused, "the rename input is not focused");
        cx.simulate_input("2");
        cx.simulate_keystrokes("enter");
        draw_explorer(cx);
        assert!(
            canonical_root.join("assets2").is_dir() && !assets.exists(),
            "changes to the typed name"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Right-clicking the margin also works in icon and column views; in icon view the name input appears in the cell
    /// and can be typed into (input used to exist only in tree view). In column view, the margin targets that level's folder.
    #[gpui::test]
    fn icons_and_columns_offer_the_blank_menu_too(cx: &mut gpui::TestAppContext) {
        let (root, canonical_root, workspace, cx) =
            open_empty_project("mycoder_blank_menu_views", cx);
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.set_explorer_view(ExplorerView::Icons, cx)
        });
        draw_explorer(cx);
        let blank = gpui::point(px(RAIL_WIDTH + 60.), px(TITLEBAR_HEIGHT + 200.));
        right_click(blank, cx);
        assert_eq!(
            open_menu(&workspace, cx),
            Some((canonical_root.clone(), true)),
            "the icon-view margin = the current folder's menu"
        );
        create_folder_from_menu(&workspace, "docs", cx);
        let docs = canonical_root.join("docs");
        assert!(
            docs.is_dir(),
            "a folder is created with the typed name in icon view too"
        );

        // Enter docs in column view: two levels [root | docs]. The docs level's margin = docs; to the right of it is also docs.
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.set_explorer_view(ExplorerView::Columns, cx);
            workspace.enter_dir(docs.clone(), cx);
        });
        draw_explorer(cx);
        right_click(
            gpui::point(px(RAIL_WIDTH + 150. + 60.), px(TITLEBAR_HEIGHT + 200.)),
            cx,
        );
        assert_eq!(open_menu(&workspace, cx), Some((docs.clone(), true)));
        right_click(
            gpui::point(px(RAIL_WIDTH + 60.), px(TITLEBAR_HEIGHT + 200.)),
            cx,
        );
        assert_eq!(
            open_menu(&workspace, cx),
            Some((canonical_root.clone(), true)),
            "the earlier level's margin is that level's folder"
        );
        right_click(
            gpui::point(px(RAIL_WIDTH + 300. + 60.), px(TITLEBAR_HEIGHT + 200.)),
            cx,
        );
        assert_eq!(
            open_menu(&workspace, cx),
            Some((docs, true)),
            "to the right of the level is the current folder"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
