// Source: the ⌘P behavior "recently opened files first, ignored files on the second pass" (D19) was inspired by
// stablyai/orca@646e9a5's `docs/site/content/docs/model/quick-open.mdx` and
// `src/shared/quick-open-filter.ts` (`ignoredPass`) (the implementation is independent).
use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_file_finder(
        &mut self,
        _: &FileFinder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let worktree_for_list = worktree.clone();
        let files_task = cx.background_executor().spawn({
            let host = worktree_for_list.host().clone();
            let root = worktree_for_list.root().to_path_buf();
            // 50k: measured refilter ~10ms/key = within one frame (examples/bench_fuzzy,
            // the "keep up with fzf+rg" line in terminal-stack-2026 §4). Enumeration is backgrounded, so it does not affect open speed.
            async move { project::all_files_on(host.as_ref(), &root, 50_000) }
        });
        cx.spawn(async move |_workspace, cx| {
            let files = files_task.await;
            let _ = handle.update(cx, |workspace, window, cx| {
                // Move recently opened files up (D19). Index in newest-first order → bonus points.
                let recent: HashMap<&Path, usize> = workspace
                    .active_slot()
                    .map(|slot| {
                        slot.explorer
                            .recent_files()
                            .iter()
                            .enumerate()
                            .map(|(rank, path)| (path.as_path(), rank))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut items: Vec<PickerItem> = files
                    .iter()
                    .enumerate()
                    .map(|(id, (path, relative))| {
                        let boost = recent
                            .get(path.as_path())
                            .map_or(0, |rank| finder_recent_boost(*rank));
                        PickerItem::new(id, relative.clone()).with_boost(boost)
                    })
                    .collect();
                // In an empty project (zero entries), show a create action
                // (so ⌘P is not a dead end).
                if items.is_empty() {
                    items.push(PickerItem::new(
                        FINDER_ACTION_NEW_FILE,
                        i18n::t!("finder.new_file"),
                    ));
                    items.push(PickerItem::new(
                        FINDER_ACTION_NEW_DIR,
                        i18n::t!("finder.new_dir"),
                    ));
                }
                workspace.overlays.picker_files = files.into_iter().map(|(path, _)| path).collect();
                workspace.open_picker(
                    PickerMode::Files,
                    i18n::t!("finder.files"),
                    items,
                    window,
                    cx,
                );
                // Only when the first pass finds nothing, show "Search ignored files too" (second pass).
                if let Some(picker) = workspace.overlays.picker.clone() {
                    picker.update(cx, |picker, cx| {
                        picker.set_fallback_action(
                            Some((
                                FINDER_ACTION_SEARCH_IGNORED,
                                SharedString::from(i18n::t!("finder.search_ignored")),
                            )),
                            cx,
                        )
                    });
                }
            });
        })
        .detach();
    }

    /// The second ⌘P pass (D19): gather files hidden by gitignore in the background and append them to the current Picker
    /// (with a negative bonus, so they always rank below first-pass matches). The Picker stays open with the same query.
    fn search_ignored_files(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.overlays.picker.clone() else {
            return;
        };
        let Some(root) = self
            .active_worktree()
            .map(|worktree| worktree.root().to_path_buf())
        else {
            return;
        };
        let listed: std::collections::HashSet<PathBuf> =
            self.overlays.picker_files.iter().cloned().collect();
        picker.update(cx, |picker, cx| {
            picker.set_fallback_action(
                Some((
                    FINDER_ACTION_IGNORED_EMPTY,
                    SharedString::from(i18n::t!("finder.searching_ignored")),
                )),
                cx,
            )
        });
        cx.spawn(async move |workspace, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { project::ignored_files_local(&root, &listed, 50_000) })
                .await;
            let updated = workspace.update(cx, |workspace, cx| {
                // Discard it if the Picker was closed or another Picker was opened while waiting.
                if workspace.overlays.picker.as_ref() != Some(&picker)
                    || workspace.overlays.picker_mode != PickerMode::Files
                {
                    return;
                }
                let start = workspace.overlays.picker_files.len();
                let detail = SharedString::from(i18n::t!("finder.ignored_detail"));
                let items = found
                    .iter()
                    .enumerate()
                    .map(|(offset, (_, relative))| {
                        PickerItem::new(start + offset, relative.clone())
                            .with_detail(detail.clone())
                            .with_boost(FINDER_IGNORED_BOOST)
                    })
                    .collect();
                workspace
                    .overlays
                    .picker_files
                    .extend(found.into_iter().map(|(path, _)| path));
                picker.update(cx, |picker, cx| {
                    picker.append_items(items, cx);
                    picker.set_fallback_action(
                        Some((
                            FINDER_ACTION_IGNORED_EMPTY,
                            SharedString::from(i18n::t!("finder.ignored_not_found")),
                        )),
                        cx,
                    );
                });
            });
            if let Err(error) = updated {
                eprintln!("Could not apply the list of ignored files: {error:#}");
            }
        })
        .detach();
    }

    /// ⌘⇧P command palette (M13): list [`CommandRegistry`] entries with both name and key, and
    /// dispatch the action on confirmation (after closing, so it resolves in the Editor/Workspace context).
    pub(crate) fn open_command_palette(
        &mut self,
        _: &CommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Effective keymap (defaults + the user's keymap.json), so hints match what is bound.
        let rows = effective_binding_rows(cx);
        let mut items: Vec<PickerItem> = COMMAND_REGISTRY
            .entries()
            .iter()
            .enumerate()
            // Do not show "New thread (…)" for disabled agents (O16).
            .filter(|(_, entry)| {
                editor_area::agent_for_thread_action(entry.action_name)
                    .is_none_or(|agent| settings::agent_label_enabled(cx, agent))
            })
            .map(|(id, entry)| {
                let mut item = PickerItem::new(id, i18n::t!(entry.label_key));
                if let Some(key) = display_key_for_action(&rows, entry.action_name) {
                    item = item.with_detail(keymap_core::keystroke_label(&key));
                }
                item
            })
            .collect();
        // "New thread (…)" for agents added in Settings (H1). It has no action, so look it up by row id.
        self.overlays.picker_agent_threads = settings::agent_catalog(cx)
            .customs()
            .iter()
            .map(|custom| SharedString::from(custom.label.clone()))
            .filter(|label| settings::agent_label_enabled(cx, label))
            .collect();
        items.extend(self.overlays.picker_agent_threads.iter().enumerate().map(
            |(position, label)| {
                PickerItem::new(
                    PALETTE_CUSTOM_AGENT_ROW + position,
                    i18n::t!("cmd.new_thread_with", "agent" => label.as_ref()),
                )
            },
        ));
        self.open_picker(
            PickerMode::Commands,
            i18n::t!("palette.placeholder"),
            items,
            window,
            cx,
        );
    }

    /// ⌘O switcher (two levels, M12-12): puts project rows and their branch/worktree rows
    /// into one list (UI-SPEC §7). Opens immediately with just the project rows; the worktree list and
    /// ahead/behind/dirty info is gathered in the background and inserted later (to keep opening fast).
    pub(crate) fn open_project_switcher(
        &mut self,
        _: &ProjectSwitcher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_session_mut().picker_worktree_rows = Vec::new();
        let items = self.build_switcher_items(&[], cx).0;
        self.open_picker(
            PickerMode::Projects,
            i18n::t!("finder.projects"),
            items,
            window,
            cx,
        );
        // Background gathering: each project's worktree list + status for each (two git commands per worktree).
        let sources: Vec<(usize, Arc<dyn Host>, PathBuf)> = self
            .project_sessions
            .projects
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                (
                    index,
                    slot.worktree.host().clone(),
                    slot.worktree.root().to_path_buf(),
                )
            })
            .collect();
        cx.spawn(async move |workspace, cx| {
            let collected = cx
                .background_executor()
                .spawn(async move {
                    sources
                        .into_iter()
                        .map(|(index, host, root)| {
                            let rows: Vec<(project::GitWorktree, project::WorktreeStatus)> =
                                project::git_worktrees_on(host.as_ref(), &root)
                                    .into_iter()
                                    .map(|worktree| {
                                        let status = project::worktree_status_on(
                                            host.as_ref(),
                                            &worktree.path,
                                        )
                                        .unwrap_or_default();
                                        (worktree, status)
                                    })
                                    .collect();
                            (index, rows)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                // Only insert it while ⌘O is still open in Projects mode.
                if workspace.overlays.picker_mode != PickerMode::Projects {
                    return;
                }
                let Some(picker) = workspace.overlays.picker.clone() else {
                    return;
                };
                let (items, rows) = workspace.build_switcher_items(&collected, cx);
                workspace.active_session_mut().picker_worktree_rows = rows;
                picker.update(cx, |picker, cx| picker.set_items(items, cx));
            });
        })
        .detach();
    }

    /// Build ⌘O rows: project rows (● color + name + path + running dot) and their
    /// worktree rows (⎇ branch + ↑↓/dirty + running dot). Returns
    /// (items, and a table from id-1000 → (path, slot of the project it is listed under)).
    pub(crate) fn build_switcher_items(
        &self,
        collected: &[(usize, Vec<(project::GitWorktree, project::WorktreeStatus)>)],
        cx: &App,
    ) -> (Vec<PickerItem>, Vec<(PathBuf, usize)>) {
        let registry = cx.try_global::<agent_panel::RunningRegistry>();
        // Use the thread color for states shown in ambient (running / awaiting approval / completed unread) as the dot. No dot for Idle.
        let running_dots = |path: &Path| -> Vec<Hsla> {
            registry
                .and_then(|registry| registry.0.get(path))
                .map(|rows| {
                    rows.iter()
                        .filter(|(_, _, activity)| activity.is_signal())
                        .map(|(_, color, _)| *color)
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut items = Vec::new();
        let mut rows: Vec<(PathBuf, usize)> = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            let root = slot.worktree.root();
            items.push(
                PickerItem::new(index, slot.name.clone())
                    .with_detail(root.display().to_string())
                    .with_accent(slot.color)
                    .with_dots(running_dots(root)),
            );
            let Some((_, worktrees)) = collected.iter().find(|(i, _)| *i == index) else {
                continue;
            };
            for (worktree, status) in worktrees {
                let branch = worktree
                    .branch
                    .clone()
                    .unwrap_or_else(|| "(detached)".to_string());
                let mut meta = String::new();
                if worktree.path == root {
                    meta.push_str("✓ ");
                }
                if status.ahead > 0 {
                    meta.push_str(&format!("↑{} ", status.ahead));
                }
                if status.behind > 0 {
                    meta.push_str(&format!("↓{} ", status.behind));
                }
                if status.dirty {
                    meta.push('●');
                }
                let name = worktree
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                let detail = format!("{name}  {}", meta.trim_end())
                    .trim_end()
                    .to_string();
                items.push(
                    PickerItem::new(1000 + rows.len(), format!("    ⎇ {branch}"))
                        .with_detail(detail)
                        .with_dots(running_dots(&worktree.path)),
                );
                rows.push((worktree.path.clone(), index));
            }
        }
        (items, rows)
    }

    /// The destination slot of the row selected in ⌘O (only while open). For a worktree row, use that worktree's slot
    /// if it is open as a slot, otherwise the slot of the project it is listed under (same destination as on confirmation,
    /// see `open_worktree_target`).
    fn switcher_selected_slot(&self, cx: &App) -> Option<usize> {
        if self.overlays.picker_mode != PickerMode::Projects {
            return None;
        }
        let id = self.overlays.picker.as_ref()?.read(cx).selected_id()?;
        let projects = &self.project_sessions.projects;
        if id < 1000 {
            return (id < projects.len()).then_some(id);
        }
        let (path, parent) = self.active_session().picker_worktree_rows.get(id - 1000)?;
        projects
            .iter()
            .position(|slot| slot.worktree.root() == path.as_path())
            .or(Some(*parent))
    }

    /// Which rail slot should highlight the destination of the row selected in ⌘O (user request, 2026-10-01).
    /// Let the user visually connect a project picked by name to its place on the rail.
    /// Only integration-target slots appear on the rail, so a Task's destination is the integration slot of the same repository
    /// (lit the same way as the current slot, see `render_rail`). Empty if ⌘O is closed.
    pub(crate) fn switcher_rail_slots(&self, cx: &App) -> Vec<usize> {
        let projects = &self.project_sessions.projects;
        let Some((target, slot)) = self
            .switcher_selected_slot(cx)
            .and_then(|index| projects.get(index).map(|slot| (index, slot)))
        else {
            return Vec::new();
        };
        if slot.task_space.is_integration() {
            return vec![target];
        }
        let repository = slot.task_space.repository_id.as_str();
        if repository.is_empty() {
            return Vec::new();
        }
        projects
            .iter()
            .enumerate()
            .filter(|(_, other)| {
                other.task_space.is_integration() && other.task_space.repository_id == repository
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// Confirm a ⌘O worktree row: do nothing if it is the current project, switch if it is on the rail, or
    /// **open it in this window's rail** if absent (the window model was updated in M10-2; a new window requires an explicit right-click).
    pub(crate) fn open_worktree_target(
        &mut self,
        path: PathBuf,
        branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .project_sessions
            .projects
            .iter()
            .position(|slot| slot.worktree.root() == path.as_path())
        {
            self.switch_project(index, window, cx);
            return;
        }
        let host = match self.active_worktree() {
            Some(worktree) => worktree.host().clone(),
            None => host::LocalHost::shared(),
        };
        self.open_folder_in_rail(host, path, branch, cx);
    }

    // ── unified "+" open (open actions + recent) ──

    /// The unified rail `+` launcher. Puts fixed folder/file actions + recent items (descending opened_at)
    /// into the same wide `.palette` as ⌘O. Recent rows carry a ● identity color + a running-thread dot
    /// (orientation by color). ⏎ = open in the current rail. The id is an index into `picker_open_rows`.
    /// The menu "Open Recent…" / palette. Opens the launcher (recent items + open actions).
    /// Enter = add to the rail and switch / ⌘⏎ = new window (compatible with VSCode's Open Recent).
    pub(crate) fn open_recent_action(
        &mut self,
        _: &OpenRecent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_launcher(window, cx);
    }

    /// The menu "Open…". Native folder picker → add to the rail.
    pub(crate) fn open_dialog_action(
        &mut self,
        _: &OpenDialog,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_project_via_dialog(cx);
    }

    pub(crate) fn open_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The Recent rows come from the DB: read them off the UI thread, then open the picker.
        let Some(storage) = self.persistence.storage.clone() else {
            self.show_launcher(Vec::new(), window, cx);
            return;
        };
        let recents = cx
            .background_executor()
            .spawn(async move { storage.recent_local_projects().unwrap_or_default() });
        cx.spawn_in(window, async move |workspace, cx| {
            let recents = recents.await;
            let shown = workspace.update_in(cx, |workspace, window, cx| {
                workspace.show_launcher(recents, window, cx)
            });
            if let Err(error) = shown {
                eprintln!("Unable to open the launcher (window no longer exists): {error:#}");
            }
        })
        .detach();
    }

    /// The ● color of a "Recent" row. If it is open on the rail, use that slot's color (continuous orientation); otherwise derive a stable palette color from the key
    /// (path/uri) and bake it in (unchanged on reopen; never reads the disk).
    pub(crate) fn recent_accent(&self, open_root: Option<&Path>, key: &str) -> Hsla {
        if let Some(root) = open_root {
            if let Some(slot) = self
                .project_sessions
                .projects
                .iter()
                .find(|slot| slot.worktree.root() == root)
            {
                return slot.color;
            }
        }
        let hash = key.bytes().fold(0usize, |acc, byte| {
            acc.wrapping_mul(31).wrapping_add(byte as usize)
        });
        project_color(hash % theme_core::IDENTITY_PALETTE_HEXES.len())
    }

    // ── theme selector (Picker with live preview, ⌘⇧T, M3) ──

    /// Open the theme selector. Lists built-in + user themes in a Picker and previews immediately as the selection moves.
    pub(crate) fn open_theme_selector(
        &mut self,
        _: &ThemeSelector,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let themes = theme_core::available_themes(self.themes_dir(cx).as_deref());
        let items = themes
            .iter()
            .enumerate()
            .map(|(id, (name, source))| {
                let detail = match source {
                    ThemeSource::BuiltIn(_) => i18n::t!("theme.builtin"),
                    ThemeSource::User(_) => i18n::t!("theme.user"),
                };
                PickerItem::new(id, name.clone()).with_detail(detail)
            })
            .collect();
        self.overlays.picker_themes = themes;
        self.overlays.theme_before_preview = Some(self.theme_base.clone());
        self.open_picker(
            PickerMode::Themes,
            i18n::t!("theme.picker_placeholder"),
            items,
            window,
            cx,
        );
    }

    /// The location of user themes ([`settings::user_themes_dir`]). `None` for non-persisted windows (screenshots, tests).
    pub(crate) fn themes_dir(&self, cx: &App) -> Option<PathBuf> {
        self.persistence.session_writer.as_ref()?;
        settings::user_themes_dir(cx)
    }

    /// Apply settings' `theme_overrides` to the theme before overriding, then apply it (all theme-reading paths go through here).
    pub(crate) fn apply_base_theme(&mut self, base: Theme, cx: &mut Context<Self>) {
        let mut theme = base.clone();
        settings::apply_theme_overrides(&mut theme, cx);
        self.theme_base = base;
        self.apply_theme(theme, cx);
    }

    /// Apply a theme immediately (propagates to our own chrome + editor + Agent panel + Picker).
    pub(crate) fn apply_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        // Chat sessions have no slot and live outside the indices (the search panel's color lookup gets `None` from `get(index)`).
        let sessions = self
            .project_sessions
            .sessions()
            .chain(self.project_sessions.chat.iter())
            .enumerate();
        for (index, session) in sessions {
            for tab in &session.editor_area.tabs {
                match &tab.content {
                    TabContent::Editor { editor, .. } => {
                        editor.update(cx, |editor, cx| editor.set_theme(theme.clone(), cx));
                    }
                    TabContent::Image(view) => {
                        view.update(cx, |view, cx| view.set_theme(theme.clone(), cx));
                    }
                    // The same Entity as the session's `review` (repainted together below).
                    TabContent::Review(_) => {}
                    // The terminal is the session's `terminal_dock` one (the whole dock is repainted below).
                    TabContent::Terminal { .. } => {}
                    // The search panel follows the theme itself (it holds its own Theme copy).
                    TabContent::Search(_) => {}
                    // The persistent Agents tab is outside `self.tabs` (the panel follows the theme itself).
                    TabContent::Agent(_) => {}
                }
            }
            // The Git surface is not a tab: keep its theme / project color current too.
            let git_accent = self
                .project_sessions
                .projects
                .get(index)
                .map(|slot| slot.color)
                .unwrap_or_else(|| project_color(index));
            session.git_panel.update(cx, |panel, cx| {
                panel.set_visuals(theme.clone(), git_accent);
                cx.notify();
            });
            if let Some(review) = &session.review {
                review.update(cx, |review, cx| review.set_theme(theme.clone(), cx));
            }
            if let Some(split) = &session.editor_area.split_editor {
                split.update(cx, |editor, cx| editor.set_theme(theme.clone(), cx));
            }
            // The Git workspace's input fields (commit message / branch name) are EditorViews too.
            let git_inputs: Vec<Entity<EditorView>> = {
                let panel = session.git_panel.read(cx);
                std::iter::once(panel.message.clone())
                    .chain(panel.branch_name.clone())
                    .collect()
            };
            for editor in git_inputs {
                editor.update(cx, |editor, cx| editor.set_theme(theme.clone(), cx));
            }
            for panel in &session.fleet_agents {
                panel.update(cx, |panel, cx| panel.set_theme(theme.clone(), cx));
            }
            if let Some(panel) = &session.search_panel {
                let accent = self
                    .project_sessions
                    .projects
                    .get(index)
                    .map(|slot| slot.color)
                    .unwrap_or_else(|| project_color(index));
                panel.update(cx, |panel, cx| panel.set_theme(theme.clone(), accent, cx));
            }
            session
                .terminal_dock
                .update(cx, |dock, cx| dock.set_theme(theme.clone(), cx));
            session
                .tests_dock
                .update(cx, |dock, cx| dock.set_theme(theme.clone(), cx));
        }
        if let Some(picker) = &self.overlays.picker {
            picker.update(cx, |picker, cx| picker.set_theme(theme.clone(), cx));
        }
        // The callable-from-anywhere terminal (O24, C13) does not belong to a project, so repaint it here.
        if let Some(floating) = &self.chrome.floating_terminal {
            let accent = theme.fg2;
            floating.dock.update(cx, |dock, cx| {
                dock.set_theme(theme.clone(), cx);
                dock.set_accent(accent, cx);
            });
        }
        cx.notify();
    }

    /// Apply a preview when the highlight moves (without saving).
    pub(crate) fn preview_theme(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some((_, source)) = self.overlays.picker_themes.get(id) {
            if let Ok(theme) = Theme::load(source) {
                self.apply_base_theme(theme, cx);
            }
        }
    }
    /// Confirm a theme (apply it + save the theme name to settings, so it persists across restarts).
    pub(crate) fn commit_theme(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some((_, source)) = self.overlays.picker_themes.get(id).cloned() else {
            return;
        };
        let Ok(theme) = Theme::load(&source) else {
            return;
        };
        let name = theme.name.to_string();
        self.apply_base_theme(theme, cx);
        self.overlays.theme_before_preview = None;
        // set_user_value = persist + reload the global immediately (the theme chip in Settings follows in the same render).
        let result = settings::set_user_value(cx, "theme", serde_json::Value::String(name));
        self.report_settings_save(result, cx);
    }

    pub(crate) fn open_picker(
        &mut self,
        mode: PickerMode,
        placeholder: String,
        items: Vec<PickerItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = self.theme.clone();
        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        // The input field is a proper single-line IME input (composition, paste, and replacing a selection all work).
        // ⏎ is received as Submit (not from the ⏎ that commits an IME composition).
        let input = cx.new(|cx| {
            let mut input = EditorView::plain(theme.clone(), accent, true, cx);
            input.set_typography(PICKER_INPUT_FONT_SIZE, 4, cx);
            input
        });
        let picker = cx.new(|cx| {
            let mut picker = Picker::new(placeholder, items, theme, accent, cx);
            picker.set_input(input.clone().into(), cx);
            picker
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.overlays.picker_subscriptions = vec![
            cx.subscribe_in(&picker, window, Self::on_picker_event),
            cx.observe(&input, |workspace, input, cx| {
                workspace.on_picker_input_changed(&input, cx)
            }),
            cx.subscribe(&input, |workspace, _input, event: &ComposerEvent, cx| {
                if *event == ComposerEvent::Submit {
                    if let Some(picker) = workspace.overlays.picker.clone() {
                        picker.update(cx, |picker, cx| picker.confirm_selected(cx));
                    }
                }
            }),
        ];
        self.overlays.picker_mode = mode;
        self.overlays.picker = Some(picker);
        self.overlays.picker_input = Some(input);
        cx.notify();
    }

    /// The Picker's input changed (typing, paste, undo, composition). While composing, wait for confirmation without filtering
    /// (so the order does not jump mid-romaji or mid-kana). Ignore notifications where the content is unchanged, such as caret blinks.
    fn on_picker_input_changed(&mut self, input: &Entity<EditorView>, cx: &mut Context<Self>) {
        let Some(picker) = self.overlays.picker.clone() else {
            return;
        };
        let (empty, composing, query) = {
            let input = input.read(cx);
            (
                input.buffer().len_bytes() == 0,
                input.has_marked_text(),
                input.first_line_text(),
            )
        };
        let changed = !composing && picker.read(cx).query() != query;
        picker.update(cx, |picker, cx| {
            picker.set_input_empty(empty, cx);
            if changed {
                picker.set_query(query.clone(), cx);
            }
        });
        // Workspace symbols are searched on the server: typing asks jdtls again instead of
        // filtering the (possibly empty) list fetched at initialization.
        if changed && self.overlays.picker_mode == PickerMode::WorkspaceSymbols {
            self.schedule_workspace_symbol_search(cx, query);
        }
    }

    /// Enter a word into the Picker programmatically (for development probes). Put the same word in the input field to match the appearance,
    /// and apply filtering immediately (so an immediate confirmation picks the filtered row).
    #[cfg(debug_assertions)]
    pub(crate) fn set_picker_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(input) = self.overlays.picker_input.clone() {
            input.update(cx, |input, cx| input.set_plain_text(query, cx));
        }
        if let Some(picker) = self.overlays.picker.clone() {
            picker.update(cx, |picker, cx| {
                picker.set_input_empty(query.is_empty(), cx);
                picker.set_query(query, cx);
            });
        }
    }

    /// Whether the Picker's input is in mid-composition (has unconfirmed characters).
    fn picker_input_composing(&self, cx: &App) -> bool {
        self.overlays
            .picker_input
            .as_ref()
            .is_some_and(|input| input.read(cx).has_marked_text())
    }

    /// The surface hosting the Picker. Receives the input field's key bindings (↑↓, ⇧⏎, tab, esc, ⌘⏎, ⌘V) before the field does and routes them to
    /// move selection, confirm, or close (the field is single-line, so newlines and indentation are not inserted).
    pub(crate) fn render_picker(
        &self,
        picker: Entity<Picker>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let up = picker.clone();
        let down = picker.clone();
        let secondary = picker.clone();
        div()
            .absolute()
            .inset_0()
            .capture_action(move |_: &editor_view::MoveUp, _window, cx| {
                cx.stop_propagation();
                up.update(cx, |picker, cx| picker.select_previous(cx));
            })
            .capture_action(move |_: &editor_view::MoveDown, _window, cx| {
                cx.stop_propagation();
                down.update(cx, |picker, cx| picker.select_next(cx));
            })
            .capture_action(|_: &editor_view::InsertNewline, _window, cx| {
                cx.stop_propagation();
            })
            .capture_action(|_: &editor_view::TabIndent, _window, cx| {
                cx.stop_propagation();
            })
            .capture_action(|_: &editor_view::Outdent, _window, cx| {
                cx.stop_propagation();
            })
            // ⌘V pastes only the first line (a word containing newlines cannot go into a single-line field).
            .capture_action(cx.listener(|this, _: &editor_view::Paste, _window, cx| {
                cx.stop_propagation();
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                let line = text.lines().next().unwrap_or_default().to_string();
                if let Some(input) = this.overlays.picker_input.clone() {
                    input.update(cx, |input, cx| input.insert_text(&line, cx));
                }
            }))
            // ⌘⏎ = secondary confirmation (e.g. open in a new window). In the input field's Editor context this is agent::SubmitPrompt.
            .capture_action(move |_: &agent_panel::SubmitPrompt, _window, cx| {
                cx.stop_propagation();
                secondary.update(cx, |picker, cx| picker.confirm_selected_secondary(cx));
            })
            // esc (the input field forwards `editor::Cancel` to the parent except when collapsing multiple cursors). esc during composition
            // cancels the composition (handled by the IME).
            .on_action(cx.listener(|this, _: &editor_view::Cancel, _window, cx| {
                if this.picker_input_composing(cx) {
                    return;
                }
                if let Some(picker) = this.overlays.picker.clone() {
                    picker.update(cx, |picker, cx| picker.dismiss(cx));
                }
            }))
            .child(picker)
    }

    pub(crate) fn on_picker_event(
        &mut self,
        _picker: &Entity<Picker>,
        event: &PickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // Only the theme selector previews immediately on highlight movement (live preview).
            PickerEvent::Highlighted(id) => {
                if self.overlays.picker_mode == PickerMode::Themes {
                    self.preview_theme(*id, cx);
                }
            }
            // ⌘⏎ = open in a new window (compatible with VSCode's Open Recent). The corresponding rows are
            // only the launcher's "Recent (local)" rows. Everything else falls back to normal confirmation.
            PickerEvent::ConfirmedSecondary(id) => {
                let id = *id;
                if self.overlays.picker_mode == PickerMode::OpenLauncher {
                    if let Some(OpenRow::RecentLocal(path)) =
                        self.active_session_mut().picker_open_rows.get(id).cloned()
                    {
                        self.close_picker(window, cx);
                        let host: Arc<dyn Host> = host::LocalHost::shared();
                        self.record_recent_project(host.as_ref(), &path, cx);
                        self.open_source_as_window(ProjectSource::local(path), cx);
                        return;
                    }
                }
                self.on_picker_event(_picker, &PickerEvent::Confirmed(id), window, cx);
            }
            PickerEvent::Confirmed(id) => {
                let id = *id;
                let mode = self.overlays.picker_mode;
                // The indexing placeholder is not a real symbol: keep the picker open.
                if mode == PickerMode::WorkspaceSymbols && id == super::WORKSPACE_SYMBOLS_PENDING_ID
                {
                    return;
                }
                // A no-match row in ⌘P does not close the Picker (it searches the second pass and appends in place).
                if mode == PickerMode::Files
                    && (id == FINDER_ACTION_SEARCH_IGNORED || id == FINDER_ACTION_IGNORED_EMPTY)
                {
                    if id == FINDER_ACTION_SEARCH_IGNORED {
                        self.search_ignored_files(cx);
                    }
                    return;
                }
                self.close_picker(window, cx);
                match mode {
                    PickerMode::Fonts => self.commit_font(id, cx),
                    PickerMode::Shells => self.commit_shell(id, cx),
                    PickerMode::ShellsForNewTerminal => {
                        self.commit_new_terminal_shell(id, window, cx)
                    }
                    PickerMode::Pulls => self.open_selected_pull(id, window, cx),
                    PickerMode::Files => {
                        // The create action for an empty project (sentinel id): connects to the Explorer's
                        // inline naming (the left dock is opened so the naming input is visible).
                        if id == FINDER_ACTION_NEW_FILE || id == FINDER_ACTION_NEW_DIR {
                            let Some(root) = self
                                .active_worktree()
                                .map(|worktree| worktree.root().to_path_buf())
                            else {
                                return;
                            };
                            let kind = if id == FINDER_ACTION_NEW_FILE {
                                NamingKind::NewFile
                            } else {
                                NamingKind::NewDir
                            };
                            self.chrome.show_left = true;
                            self.start_naming(kind, root, true, window, cx);
                            return;
                        }
                        if let Some(path) = self.overlays.picker_files.get(id).cloned() {
                            self.record_nav_position(cx); // ⌘P also records navigation history
                            self.open_file(path, window, cx);
                        }
                    }
                    PickerMode::Projects => {
                        // id >= 1000 is a worktree row (M12-12): switch rails or open in a new window.
                        if id >= 1000 {
                            if let Some((path, _)) = self
                                .active_session_mut()
                                .picker_worktree_rows
                                .get(id - 1000)
                                .cloned()
                            {
                                self.open_worktree_target(path, None, window, cx);
                            }
                        } else {
                            self.switch_project(id, window, cx);
                        }
                    }
                    PickerMode::Themes => self.commit_theme(id, cx),
                    PickerMode::Symbols => {
                        if let (Some(row), Some(editor)) = (
                            self.active_session_mut()
                                .editor_area
                                .picker_symbol_rows
                                .get(id)
                                .copied(),
                            self.active_editor(),
                        ) {
                            self.record_nav_position(cx);
                            editor.update(cx, |view, cx| view.reveal_position(row, 0, cx));
                        }
                    }
                    PickerMode::WorkspaceSymbols => {
                        if let Some((path, line, character)) = self
                            .active_session_mut()
                            .editor_area
                            .picker_workspace_symbols
                            .get(id)
                            .cloned()
                        {
                            self.record_nav_position(cx);
                            self.open_file_then(path, window, cx, move |editor, cx| {
                                editor.reveal_lsp_position(line, character, cx)
                            });
                        }
                    }
                    PickerMode::Commands => {
                        // "New thread (…)" for an agent added in Settings (H1).
                        if let Some(label) =
                            id.checked_sub(PALETTE_CUSTOM_AGENT_ROW)
                                .and_then(|position| {
                                    self.overlays.picker_agent_threads.get(position).cloned()
                                })
                        {
                            self.new_agent_thread_with(&label, cx);
                            return;
                        }
                        // The palette is already closed (close_picker above), so focus has returned to the editor and
                        // the action resolves in the Editor/Workspace context.
                        if let Some(entry) = COMMAND_REGISTRY.get(id) {
                            match cx.build_action(entry.action_name, None) {
                                Ok(action) => window.dispatch_action(action, cx),
                                Err(error) => eprintln!(
                                    "Palette: could not resolve {}: {error}",
                                    entry.action_name
                                ),
                            }
                        }
                    }
                    PickerMode::OpenLauncher => {
                        match self.active_session_mut().picker_open_rows.get(id).cloned() {
                            Some(OpenRow::OpenFolder) => self.add_project_via_dialog(cx),
                            Some(OpenRow::OpenFile) => self.open_file_from_launcher(cx),
                            Some(OpenRow::RecentLocal(path)) => self.add_project_slot(path, cx),
                            None => {}
                        }
                    }
                }
            }
            PickerEvent::Dismissed => {
                // If the theme selector is cancelled, revert the preview.
                if self.overlays.picker_mode == PickerMode::Themes {
                    if let Some(theme) = self.overlays.theme_before_preview.take() {
                        self.apply_base_theme(theme, cx);
                    }
                }
                self.close_picker(window, cx);
            }
        }
    }

    pub(crate) fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.picker = None;
        self.overlays.picker_input = None;
        self.overlays.picker_subscriptions.clear();
        match self.active_editor() {
            Some(editor) => {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            None => window.focus(&self.focus_handle, cx),
        }
        cx.notify();
    }

    // ── Project search tab (Cmd+Shift+F, M6; a tab since the search rework) ──

    pub(crate) fn search_return_focus(&self, cx: &App) -> FocusHandle {
        self.active_editor()
            .map(|editor| editor.read(cx).focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }

    /// Index of the session's search tab, if one is open.
    fn search_tab_index(&self) -> Option<usize> {
        self.active_session()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.search_panel().is_some())
    }

    /// Whether the active tab of the active session is the search tab (rail icon color).
    pub(crate) fn search_tab_active(&self) -> bool {
        let area = &self.active_session().editor_area;
        area.tabs
            .get(area.active_tab)
            .is_some_and(|tab| tab.search_panel().is_some())
    }

    /// The session's retained search panel, created on first use (`None` without a project).
    /// The entity stays on the session whether the tab is open or not: query, flags, results
    /// and selection survive closing the tab.
    fn retained_search_panel(&mut self, cx: &mut Context<Self>) -> Option<Entity<SearchPanel>> {
        if let Some(panel) = self.active_session().search_panel.clone() {
            return Some(panel);
        }
        let slot = self.active_slot()?;
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let theme = self.theme.clone();
        let accent = self.accent();
        let return_focus = self.search_return_focus(cx);
        let panel = cx.new(|cx| SearchPanel::new(host, root, theme, accent, return_focus, cx));
        PanelRegistry::bind_search(&panel, cx);
        self.active_session_mut().search_panel = Some(panel.clone());
        Some(panel)
    }

    /// Push the search tab at the end of the tab row and make it active (like terminal tabs:
    /// transient, so it never lands in the window session).
    fn push_search_tab(&mut self, panel: Entity<SearchPanel>, cx: &mut Context<Self>) {
        let session = self.active_session_mut();
        session.editor_area.tabs.push(EditorTab {
            path: search_tab_key(),
            content: TabContent::Search(panel),
            transient: true,
            pinned: false,
            preview: false,
        });
        session.editor_area.active_tab = session.editor_area.tabs.len() - 1;
        self.select_surface(SurfaceSelection::Editor);
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    pub(crate) fn open_project_search(
        &mut self,
        _: &ProjectSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Chat has no project to search (same refusal as terminal tabs).
        if self.chat_mode() {
            let color = self.accent();
            self.push_toast(i18n::t!("searchpanel.needs_project").into(), color, cx);
            return;
        }
        // Same preparation as terminal tabs: Settings/Fleet/full-screen step aside.
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        self.chrome.fleet_mode = false;
        self.select_surface(SurfaceSelection::Editor);
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);

        let Some(panel) = self.retained_search_panel(cx) else {
            return;
        };
        match self.search_tab_index() {
            Some(index) => self.select_tab(index, window, cx),
            None => self.push_search_tab(panel.clone(), cx),
        }
        panel.update(cx, |panel, cx| panel.focus_input(window, cx));
        cx.notify();
    }

    /// Esc in the search panel: leave the tab for the nearest other one (the tab itself
    /// stays open with its results).
    pub(crate) fn return_from_search_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = &self.active_session().editor_area;
        let search_index = area
            .tabs
            .iter()
            .position(|tab| tab.search_panel().is_some());
        let Some(search_index) = search_index else {
            return;
        };
        let target = (0..area.tabs.len())
            .rev()
            .find(|&index| index != search_index && area.tabs[index].search_panel().is_none());
        if let Some(index) = target {
            self.select_tab(index, window, cx);
        }
    }

    pub(crate) fn on_search_panel_event(
        &mut self,
        _panel: Entity<SearchPanel>,
        event: &SearchPanelEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SearchPanelEvent::OpenMatch { path, line, column } => {
                // The search tab stays open with its results (the preview tab that opens is
                // replaced by the next result click).
                self.queue_shell_effect(ShellEffect::OpenSearchMatch {
                    path: path.clone(),
                    line: *line,
                    column: *column,
                });
            }
            SearchPanelEvent::Dismissed => {
                self.queue_shell_effect(ShellEffect::LeaveSearchTab);
            }
            // Results arrive on a foreground task; notify the shell view as well so the
            // retained subtree is rebuilt even if the panel's own notify is filtered out
            // by the renderer's tracked-entity bookkeeping.
            SearchPanelEvent::ResultsChanged => {}
        }
        cx.notify();
    }

    pub(crate) fn show_search_results(
        &mut self,
        query: String,
        results: Vec<search::FileMatch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_slot() else {
            return;
        };
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let theme = self.theme.clone();
        let accent = self.accent();
        let return_focus = self.search_return_focus(cx);
        let panel = cx.new(|cx| {
            SearchPanel::with_results(host, root, query, results, theme, accent, return_focus, cx)
        });
        PanelRegistry::bind_search(&panel, cx);
        self.active_session_mut().search_panel = Some(panel.clone());
        match self.search_tab_index() {
            Some(index) => self.select_tab(index, window, cx),
            None => self.push_search_tab(panel.clone(), cx),
        }
        cx.notify();
    }

    /// Explorer's "Search in folder" (D18): open the search tab scoped to that folder
    /// (or just replace the scope if it is already open). The scope chip clears it again.
    pub(crate) fn open_folder_search(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_context_menu(cx);
        self.open_project_search(&ProjectSearch, window, cx);
        let Some(panel) = self.active_session_mut().search_panel.clone() else {
            return;
        };
        panel.update(cx, |panel, cx| panel.set_scope(Some(folder), cx));
        panel.update(cx, |panel, cx| panel.focus_input(window, cx));
        cx.notify();
    }

    // ── Cmd+F in-buffer search / replace (M10) ──

    pub(crate) fn open_buffer_search(
        &mut self,
        _: &BufferSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_buffer_search_impl(false, window, cx);
    }

    pub(crate) fn open_buffer_replace(
        &mut self,
        _: &BufferReplace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_buffer_search_impl(true, window, cx);
    }

    /// ⌘F / ⌥⌘F. If closed, save the current position and open (using a single-line selection as the initial query).
    /// If open, just refocus it (⌥⌘F also shows the replace row).
    pub(crate) fn open_buffer_search_impl(
        &mut self,
        with_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let seed = {
            let view = editor.read(cx);
            view.buffer()
                .selections()
                .first()
                .copied()
                .filter(|selection| !selection.is_empty())
                .map(|selection| view.buffer().text_range(selection.range()))
                .filter(|text| !text.contains('\n') && text.len() <= 200)
        };
        match &mut self.active_session_mut().editor_area.buffer_search {
            Some(state) => {
                state.show_replace |= with_replace;
                state.editing_replace = with_replace;
                if let Some(seed) = seed {
                    state.query = seed;
                }
            }
            None => {
                self.active_session_mut().editor_area.buffer_search = Some(BufferSearchState {
                    query: seed.unwrap_or_default(),
                    replace: String::new(),
                    case_sensitive: false,
                    is_regex: false,
                    show_replace: with_replace,
                    editing_replace: with_replace,
                    matches: Vec::new(),
                    truncated: false,
                    current: 0,
                    error: None,
                    computed_for: None,
                    saved_position: editor.read(cx).position_snapshot(),
                    focus: cx.focus_handle(),
                });
            }
        }
        if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_ref() {
            window.focus(&state.focus.clone(), cx);
        }
        self.refresh_buffer_search(true, cx);
        cx.notify();
    }

    /// Close the ⌘F bar. `restore` = return to the position where it was opened (Esc). Clicking × closes it at the current position.
    pub(crate) fn close_buffer_search(
        &mut self,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.active_session_mut().editor_area.buffer_search.take() else {
            return;
        };
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |editor, cx| {
                editor.set_search_ranges(Vec::new(), cx);
                if restore {
                    editor.restore_position(&state.saved_position, cx);
                }
            });
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// On operations that change the active editor (tab switch, tab close, project switch/reload),
    /// collapse the ⌘F bar (matches are per-editor state, so they are not carried over, nor is the position restored).
    pub(crate) fn dismiss_buffer_search(&mut self, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .editor_area
            .buffer_search
            .take()
            .is_some()
        {
            for tab in &self.active_session_mut().editor_area.tabs {
                if let Some(editor) = tab.editor() {
                    editor.update(cx, |editor, cx| editor.set_search_ranges(Vec::new(), cx));
                }
            }
            cx.notify();
        }
    }

    /// Recompute the ⌘F search. Skip if (buffer version, query, toggles) are the same as last time
    /// (the editor's observe fires even on blink). `reveal` = select the current match and scroll it into view.
    pub(crate) fn refresh_buffer_search(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.refresh_buffer_search_from(None, reveal, cx);
    }

    /// A version of [`Self::refresh_buffer_search`] with an explicit anchor. Makes the first match at or after `anchor` the current match
    /// (`None` = the start of the previous current match, or the editor's caret position if none).
    pub(crate) fn refresh_buffer_search_from(
        &mut self,
        anchor_override: Option<usize>,
        reveal: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some(state) = self.active_session_mut().editor_area.buffer_search.as_ref() else {
            return;
        };
        let (version, caret, text) = {
            let view = editor.read(cx);
            let caret = view
                .buffer()
                .selections()
                .first()
                .map(|s| s.start())
                .unwrap_or(0);
            (view.buffer().version(), caret, view.buffer().text())
        };
        let key = (
            version,
            state.query.clone(),
            state.case_sensitive,
            state.is_regex,
        );
        if state.computed_for.as_ref() == Some(&key) {
            if reveal {
                self.reveal_current_buffer_match(cx);
            }
            return;
        }
        let anchor = anchor_override
            .or_else(|| state.matches.get(state.current).map(|range| range.start))
            .unwrap_or(caret);
        let (ranges, truncated, error) =
            match search::SearchQuery::new(&state.query, state.is_regex, state.case_sensitive) {
                Ok(query) => {
                    let mut ranges = query.find_in(&text, BUFFER_SEARCH_MAX + 1);
                    let truncated = ranges.len() > BUFFER_SEARCH_MAX;
                    ranges.truncate(BUFFER_SEARCH_MAX);
                    (ranges, truncated, None)
                }
                Err(error) => (
                    Vec::new(),
                    false,
                    Some(SharedString::from(format!("{error:#}"))),
                ),
            };
        // Make the first match at or after `anchor` current (wrap to the top if past the end).
        let current = {
            let position = ranges.partition_point(|range| range.start < anchor);
            if position >= ranges.len() {
                0
            } else {
                position
            }
        };
        if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
            state.matches = ranges.clone();
            state.truncated = truncated;
            state.error = error;
            state.current = current;
            state.computed_for = Some(key);
        }
        editor.update(cx, |editor, cx| editor.set_search_ranges(ranges, cx));
        if reveal {
            self.reveal_current_buffer_match(cx);
        }
        cx.notify();
    }

    /// Select the current match and bring it into view (scroll to the center if off-screen).
    pub(crate) fn reveal_current_buffer_match(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some(range) = self
            .active_session_mut()
            .editor_area
            .buffer_search
            .as_ref()
            .and_then(|state| state.matches.get(state.current).cloned())
        else {
            return;
        };
        editor.update(cx, |editor, cx| editor.select_byte_range(range, cx));
    }

    /// Go to the next/previous match (Enter / ⇧Enter, ‹ ›; wraps at the ends).
    pub(crate) fn step_buffer_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.refresh_buffer_search(false, cx);
        let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() else {
            return;
        };
        let len = state.matches.len();
        if len == 0 {
            return;
        }
        state.current = (state.current as isize + delta).rem_euclid(len as isize) as usize;
        self.reveal_current_buffer_match(cx);
        cx.notify();
    }

    /// Replace the current match and advance to the next one.
    pub(crate) fn replace_current_buffer_match(&mut self, cx: &mut Context<Self>) {
        self.refresh_buffer_search(false, cx);
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some((range, replacement)) = self
            .active_session_mut()
            .editor_area
            .buffer_search
            .as_ref()
            .and_then(|state| {
                state
                    .matches
                    .get(state.current)
                    .cloned()
                    .map(|range| (range, state.replace.clone()))
            })
        else {
            return;
        };
        editor.update(cx, |editor, cx| {
            editor.replace_ranges(std::slice::from_ref(&range), &replacement, cx)
        });
        // Recompute with the anchor just after the inserted text (so a replacement that re-matches the pattern does not stall).
        self.refresh_buffer_search_from(Some(range.start + replacement.len()), true, cx);
    }

    /// Replace all matches in a single transaction (one undo reverts everything). All matches are covered, even beyond the display limit.
    pub(crate) fn replace_all_buffer_matches(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some((query_text, is_regex, case_sensitive, replacement)) = self
            .active_session_mut()
            .editor_area
            .buffer_search
            .as_ref()
            .map(|state| {
                (
                    state.query.clone(),
                    state.is_regex,
                    state.case_sensitive,
                    state.replace.clone(),
                )
            })
        else {
            return;
        };
        if query_text.is_empty() {
            return;
        }
        let Ok(query) = search::SearchQuery::new(&query_text, is_regex, case_sensitive) else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let text = editor.buffer().text();
            let ranges = query.find_in(&text, usize::MAX);
            if !ranges.is_empty() {
                editor.replace_ranges(&ranges, &replacement, cx);
            }
        });
        self.refresh_buffer_search(false, cx);
        cx.notify();
    }

    /// Case-sensitivity toggle (⌘F bar; re-searches immediately after toggling).
    pub(crate) fn toggle_buffer_search_case(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
            state.case_sensitive = !state.case_sensitive;
        }
        self.refresh_buffer_search(true, cx);
    }

    /// Regex toggle (⌘F bar; re-searches immediately after toggling).
    pub(crate) fn toggle_buffer_search_regex(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
            state.is_regex = !state.is_regex;
        }
        self.refresh_buffer_search(true, cx);
    }

    /// Key handling for the Cmd+F bar (the search panel now uses a real input field;
    /// this bar and the git panel still use hand-written key handling).
    pub(crate) fn on_buffer_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.active_session_mut().editor_area.buffer_search.as_ref() else {
            return;
        };
        let show_replace = state.show_replace;
        let editing_replace = state.editing_replace && show_replace;
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "escape" => self.close_buffer_search(true, window, cx),
            // ⌘Enter (Ctrl+Enter on Windows / Linux) = replace all (only when the replace row is shown).
            // With `platform`, Windows uses the Win key, so the Ctrl+Enter label would be wrong.
            "enter" if modifiers.secondary(cx) => {
                if show_replace {
                    self.replace_all_buffer_matches(cx);
                }
            }
            "enter" if modifiers.shift => self.step_buffer_match(-1, cx),
            "enter" => {
                if editing_replace {
                    self.replace_current_buffer_match(cx);
                } else {
                    self.step_buffer_match(1, cx);
                }
            }
            "tab" if show_replace => {
                if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
                    state.editing_replace = !state.editing_replace;
                }
                cx.notify();
            }
            "backspace" => {
                if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
                    if editing_replace {
                        state.replace.pop();
                        cx.notify();
                    } else {
                        state.query.pop();
                        self.refresh_buffer_search(true, cx);
                    }
                }
            }
            // ⌘V: paste the clipboard into the active field.
            "v" if modifiers.platform => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
                    if editing_replace {
                        state.replace.push_str(&text);
                        cx.notify();
                    } else {
                        state.query.push_str(&text);
                        self.refresh_buffer_search(true, cx);
                    }
                }
            }
            _ => {
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                let Some(text) = &event.keystroke.key_char else {
                    return;
                };
                if text.is_empty() || text.chars().any(char::is_control) {
                    return;
                }
                if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
                    if editing_replace {
                        state.replace.push_str(text);
                        cx.notify();
                    } else {
                        state.query.push_str(text);
                        self.refresh_buffer_search(true, cx);
                    }
                }
            }
        }
    }

    /// Development: place the caret at (row, col) (0-based) in the active editor and type `text`.
    /// Fires [`EditorInputEvent::Typed`], for verifying completion auto-trigger offscreen.
    #[cfg(debug_assertions)]
    pub fn debug_type_probe(
        &mut self,
        row: usize,
        column: usize,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        editor.update(cx, |view, cx| {
            view.reveal_position(row, column, cx);
            view.insert_text(&text, cx);
        });
    }

    /// Development: confirm inline naming with Enter (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_confirm_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer_naming(cx).is_some() {
            self.confirm_naming(window, cx);
        }
    }

    /// Development: place the caret at (row,col) and run rename (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_rename_probe(
        &mut self,
        row: usize,
        column: usize,
        new_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.reveal_position(row, column, cx));
        }
        self.perform_rename(new_name, window, cx);
    }

    /// Development: open the quick-tools gallery at (row,col) (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_code_actions_probe(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.reveal_position(row, column, cx));
        }
        self.open_tools_launcher(window, cx);
    }

    /// Development: confirm the selected tile in the gallery and save (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_confirm_code_action(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(launcher) = self.overlays.tools_launcher.clone() {
            launcher.update(cx, |launcher, cx| {
                launcher.confirm(cx);
            });
        }
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.save_now(cx));
        }
    }

    // Development: run a "find references" (⇧F12) at (row,col) (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_references_probe(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.reveal_position(row, column, cx));
        }
        self.find_references(&FindReferences, window, cx);
    }

    // Terminal file:line links (M13). Relative paths are based on the active project's root.
    // The subscription has no window, so like pending_transient_tab we "process it on the next render".
}

/// The start of the id range for "New thread (…)" rows belonging to agents added in Settings (H1).
/// Kept far away so it does not collide with command-registry numbers (in the hundreds).
pub(crate) const PALETTE_CUSTOM_AGENT_ROW: usize = 100_000;

/// Ranking bonus for ⌘P (D19). Fuzzy-match scores span roughly tens to hundreds, so use a different magnitude
/// to guarantee that "recently opened files always rank above other matches" and "ignored files (second pass) always rank below".
/// Font size of the Picker's input field (slightly larger than the 12.5px list rows).
const PICKER_INPUT_FONT_SIZE: f32 = 13.0;

/// Number of recent items shown in the "+" launcher. Since typing filters by name and path, keep a generous count.
pub(crate) const LAUNCHER_RECENT_LIMIT: usize = 100;

const FINDER_RECENT_BOOST: i32 = 10_000;
const FINDER_IGNORED_BOOST: i32 = -10_000;

/// Bonus from recent-open rank. Newer items rank slightly higher (the newer one wins among similar matches).
fn finder_recent_boost(rank: usize) -> i32 {
    let newer = ExplorerProject::RECENT_LIMIT.saturating_sub(rank) as i32;
    FINDER_RECENT_BOOST + newer * 2
}
