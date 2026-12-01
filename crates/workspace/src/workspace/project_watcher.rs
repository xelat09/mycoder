use crate::workspace::*;

/// Should I set up file monitoring (notify)?
///
/// gpui's test scheduler is deterministic, and if a task is woken up from another OS thread, it is considered "non-deterministic".
/// Fail the test**. The monitoring thread of notify (Windows is `notify-rs windows loop`) is in the temp directory.
/// The change caused pump, and the test failed with Windows CI (2026-09-07). Each test is teardown
/// Avoiding dropping watcher first will leave a conflict (drop and the monitoring thread are asynchronous), so in the test build
/// We do not monitor ourselves. The test does not depend on the watch event (call `handle_watch_events` directly if necessary).
fn file_watching_enabled() -> bool {
    !cfg!(test)
}

impl Workspace {
    pub(crate) fn start_watcher(&mut self, cx: &mut Context<Self>) {
        let session_index = self.project_sessions.active;
        let session = self.session_mut();
        session._watch = None;
        session._watch_pump = None;
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        if !file_watching_enabled() {
            return;
        }
        // Monitoring is set at project::watch_root (notify).
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
        let debug = std::env::var_os("MYCODER_WATCH_DEBUG").is_some();
        let on_paths = move |paths: Vec<PathBuf>| {
            if debug {
                eprintln!("watch: raw event {paths:?}");
            }
            let _ = sender.unbounded_send(paths);
        };
        match project::watch_root(&host, &root, on_paths) {
            Ok(watch) => {
                if debug {
                    eprintln!("watch: Start monitoring {}", root.display());
                }
                self.session_mut()._watch = Some(watch);
            }
            Err(error) => {
                eprintln!("{error:#}");
                return;
            }
        }
        self.session_mut()._watch_pump = Some(cx.spawn(async move |workspace, cx| {
            if debug {
                eprintln!("watch: pump running");
            }
            while let Some(first) = receiver.next().await {
                let mut paths = first;
                // 200ms Confluence (folding consecutive events such as cargo build into one event).
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                while let Ok(more) = receiver.try_recv() {
                    paths.extend(more);
                }
                paths.sort();
                paths.dedup();
                if debug {
                    eprintln!("watch: Merge {} paths", paths.len());
                }
                let updated = workspace.update(cx, |workspace, cx| {
                    workspace.handle_watch_events(session_index, paths, cx)
                });
                if debug {
                    eprintln!(
                        "watch: update {:?}",
                        updated.as_ref().map(|_| "ok").map_err(|e| format!("{e}"))
                    );
                }
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    /// Reflect the watch event (merged paths):
    /// ① External modification of open buffer (auto reload/warning bar if dirty)
    /// ②Tree reconstruction ③git color + gutter diff update. gitignore target (target/ etc.) is dropped as noise.
    pub(crate) fn handle_watch_events(
        &mut self,
        session_index: usize,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.worktree.clone())
        else {
            return;
        };
        // If the folder of HTML opened in the built-in distribution changes, reload the Web tab.
        self.reload_static_web_tabs(session_index, &paths, cx);
        let mut tree_changed = false;
        let mut git_changed = false;
        for path in &paths {
            // Only index/HEAD/refs under .git is used to signal the update of git (ignoring objects etc.).
            if path
                .components()
                .any(|component| component.as_os_str() == ".git")
            {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                let in_refs = path
                    .components()
                    .any(|component| component.as_os_str() == "refs");
                if in_refs || matches!(name, "index" | "HEAD" | "ORIG_HEAD" | "packed-refs") {
                    git_changed = true;
                }
                continue;
            }
            // Delivery to open buffer (regardless of gitignore).
            if let Some(tab) = self.project_sessions.sessions[session_index]
                .tabs
                .iter()
                .find(|tab| &tab.path == path)
            {
                match &tab.content {
                    TabContent::Editor { editor, .. } => {
                        let editor = editor.clone();
                        editor.update(cx, |view, cx| view.handle_external_change(cx));
                    }
                    // The image shows the new contents of the disc in the background.reloadoverride
                    // (Similar to regenerating screenshots and automatically reloading the editor, the "outside is positive" policy).
                    TabContent::Image(view) => {
                        let view = view.clone();
                        let host = worktree.host().clone();
                        let image_path = path.clone();
                        cx.spawn(async move |_workspace, cx| {
                            let content = cx
                                .background_executor()
                                .spawn({
                                    let image_path = image_path.clone();
                                    async move { host.read_file(&image_path) }
                                })
                                .await;
                            match content {
                                Ok(content) => {
                                    // Err = Finished reading after the tab was closed and view disappeared (harmless).
                                    let _ = view.update(cx, |view, cx| {
                                        view.set_bytes(&image_path, content.bytes, cx)
                                    });
                                }
                                Err(error) => {
                                    eprintln!("Unable to reload image: {error:#}")
                                }
                            }
                        })
                        .detach();
                    }
                    // PDF: OS viewer reads the file by itself = just instructs to reload.
                    TabContent::Pdf(view) => {
                        view.update(cx, |view, cx| view.reload(cx));
                    }
                    // The change review tab is not a file (reload is mark_review_outdated below).
                    TabContent::Review(_) => {}
                    // The key for the Web tab is URL (localhost) or `file://` (built-in distribution), so file changes are not possible.
                    // It never comes here (development server is HMR, built-in distribution is `reload_static_web_tabs` above).
                    TabContent::Web { .. } => {}
                    // Terminal tab keys are not files either (O24).
                    TabContent::Terminal { .. } => {}
                    // The permanent Agents tab is not a file (it lives outside `self.tabs`).
                    TabContent::Agent(_) => {}
                }
                git_changed = true;
                continue;
            }
            if !worktree.is_ignored(path) {
                tree_changed = true;
                git_changed = true;
            }
        }
        if tree_changed {
            // Reload the tree in the background (watch fires per event, so do not read here).
            self.refresh_explorer_for(session_index, cx);
        }
        if git_changed {
            self.refresh_git_status_for(session_index, cx);
            self.mark_review_outdated(session_index, cx);
            let session = &self.project_sessions.sessions[session_index];
            if let Some(editor) = session
                .tabs
                .get(session.active_tab)
                .and_then(|tab| tab.editor().cloned())
            {
                editor.update(cx, |view, cx| view.refresh_diff(cx));
            }
        }
        // Todo board: the board follows any writer (AI/CLI/manual edit) that changes todos.md (the heart of M12-10).
        if paths
            .iter()
            .any(|path| path.ends_with(std::path::Path::new(".mycoder/todos.md")))
        {
            self.reload_todo_board_for(session_index, cx);
        }
        if tree_changed || git_changed {
            cx.notify();
        }
    }

    /// Distribute the effective settings values (font_size/tab_size/soft_wrap) to all editors (live update, M10-13).
    pub(crate) fn apply_editor_settings(&mut self, cx: &mut Context<Self>) {
        let current = settings::get(cx);
        let soft_wrap = current.soft_wrap || std::env::var_os("MYCODER_SOFT_WRAP").is_some();
        let (font_size, tab_size) = (current.font_size, current.tab_size);
        let editors: Vec<Entity<EditorView>> = self
            .project_sessions
            .sessions
            .iter()
            .chain(self.project_sessions.chat.iter())
            .flat_map(|session| {
                session
                    .tabs
                    .iter()
                    .filter_map(|tab| tab.editor().cloned())
                    .chain(session.split_editor.clone())
            })
            .collect();
        for editor in editors {
            editor.update(cx, |view, cx| {
                view.set_typography(font_size, tab_size, cx);
                view.set_soft_wrap(soft_wrap, cx);
                view.set_html_preview_evict_minutes(current.html_preview_evict_minutes, cx);
            });
        }
        // PDF and Web tabs share the same reclamation valve (grace period before discarding hidden WebViews).
        let pdf_views: Vec<Entity<PdfView>> = self
            .project_sessions
            .sessions
            .iter()
            .chain(self.project_sessions.chat.iter())
            .flat_map(|session| session.tabs.iter().filter_map(|tab| tab.pdf().cloned()))
            .collect();
        for view in pdf_views {
            view.update(cx, |view, cx| {
                view.set_evict_minutes(current.html_preview_evict_minutes, cx)
            });
        }
        let web_views: Vec<Entity<WebPreviewView>> = self
            .project_sessions
            .sessions
            .iter()
            .chain(self.project_sessions.chat.iter())
            .flat_map(|session| session.tabs.iter().filter_map(|tab| tab.web().cloned()))
            .collect();
        for view in web_views {
            view.update(cx, |view, cx| {
                view.set_evict_minutes(current.html_preview_evict_minutes, cx)
            });
        }
    }

    // ── Project color picker (right-click on rail → .mycoder/settings.json, M12-11) ──

    // Apply the chosen color to the project and save it to `.mycoder/settings.json` (persists across restarts).
}
