use crate::workspace::*;
use gpui::{canvas, point, relative, PathBuilder};

/// 1 lane (= 1 thread) in formation view. lineage Graph Grid News Commonly Read owned Data.
struct FleetLane {
    space_index: usize,
    thread_index: usize,
    branch: Option<SharedString>,
    color: Hsla,
    activity: agent_panel::ThreadActivity,
    name: SharedString,
    agent: SharedString,
    tokens_used: u32,
    tokens_max: u32,
    /// Is merge actually completed to IntegrationSpace instead of review completed?
    integrated: bool,
    /// Is HEAD progressing from base? Real OID difference to avoid drawing fixed dummy commit bead.
    has_commits: bool,
}

/// 1 branch (= 1 thread) of the lineage graph. From the main branch point `split`, go down to `elbow` at cubic,
/// From there, it reaches `tip` (advanced agent) horizontally. `beads` are commit circles (hollow) lined up in a horizontal section.
/// All coordinates are percentages of body (0..1). tip is drawn as `activity_dot` (color = attribution, shape = state).
struct GraphBranch {
    split: (f32, f32),
    control1: (f32, f32),
    control2: (f32, f32),
    elbow: (f32, f32),
    tip: (f32, f32),
    beads: Vec<(f32, f32)>,
    /// The end point of the confluence curve where the completed branch returns to the main stream (only fan-shaped Done, `None` = no confluence).
    merge: Option<(f32, f32)>,
    color: Hsla,
    activity: agent_panel::ThreadActivity,
    dashed: bool,
    name: SharedString,
    branch: Option<SharedString>,
    agent: SharedString,
    /// Click to focus (rail space × thread). Matches the coordinates of `fleet_lanes`.
    space: usize,
    thread: usize,
}

/// The backbone of the branch passed to canvas (having only the geometry of `GraphBranch` in owned and Copy). Apart from overlay
/// To draw, narrow down to coordinates + colors that do not include SharedString. Coordinates are percentages (0..1) of body.
#[derive(Clone, Copy)]
struct Spine {
    split: (f32, f32),
    control1: (f32, f32),
    control2: (f32, f32),
    elbow: (f32, f32),
    tip: (f32, f32),
    /// Completed branch → End point of main stream merging curve (`None` = no merging).
    merge: Option<(f32, f32)>,
    color: Hsla,
    dashed: bool,
}

/// lineage Graph 1-sheet printing surface (common for sector/tree, cards/hubs drawn separately). Coordinates are percentages (0..1).
/// The main stream main is horizontal (fan-shaped) or vertical (tree root→split), and branches branch from it.
struct GraphScene {
    branches: Vec<GraphBranch>,
    main_y: f32,
    /// Main stream solid line section [start, split]. In the fan shape, the dashed line starts from split (= waiting for integration).
    trunk_start_x: f32,
    trunk_split_x: f32,
    trunk_end_x: f32,
    /// Commit dot on the mainstream (fan-shaped only/hollow gray). The river/tree is empty.
    base_commits: Vec<(f32, f32)>,
    /// main / HEAD Label position (sector/river).
    head_label: (f32, f32),
    /// root node of the tree (`Some` = tree). Draw a short vertical stem at `main_y..split`.
    root: Option<(f32, f32)>,
    /// Caption above root ("base a3f9c1 · N agents running in parallel").
    caption: Option<SharedString>,
    /// Whether to place the label below (centered) the node (tree). false = Place on the right (fan/river).
    labels_below: bool,
}

/// plan Progress meter (▰▱ format of P1, mock `fleet-dashboard.html`). Round into 5 segments
/// Returns "▰▰▰▱▱ 3/5". **Do not use hue for the state** Show it as a character glyph according to the rules (draw with fg2).
pub(crate) fn plan_meter(done: u32, total: u32) -> SharedString {
    if total == 0 {
        return SharedString::default();
    }
    let filled = ((done as f32 / total as f32) * 5.0).round() as usize;
    let filled = filled.min(5);
    let meter: String = "▰".repeat(filled) + &"▱".repeat(5 - filled);
    SharedString::from(format!("{meter} {done}/{total}"))
}

/// body Returns the base Div of a circle overlay with diameter `diameter` centered on the percentage coordinates (xf,yf) with respect to the rectangle.
/// Set the left percentage to the center by moving back the radius using a negative margin. caller adds bg/border to commit.
fn dot_overlay(xf: f32, yf: f32, diameter: f32, body_h: f32) -> gpui::Div {
    div()
        .absolute()
        .left(relative(xf))
        .ml(px(-diameter / 2.0))
        .top(px(yf * body_h - diameter / 2.0))
        .size(px(diameter))
        .flex_none()
        .rounded_full()
}

/// TaskSpace where the cell is listed. All surface have `space`, so match is folded into one place.
pub(super) fn pane_space(pane: &FleetPane) -> &SpaceId {
    match pane {
        FleetPane::Agent { space, .. }
        | FleetPane::Shell { space, .. }
        | FleetPane::Task { space }
        | FleetPane::Terminal { space }
        | FleetPane::Editor { space }
        | FleetPane::Diff { space }
        | FleetPane::Tests { space }
        | FleetPane::Formation { space }
        | FleetPane::CaptainLog { space } => space,
    }
}

impl Workspace {
    pub(crate) fn toggle_fleet_mode(
        &mut self,
        _: &ToggleFleet,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The three modes are exclusive. If you press it from Chat, it will "go to Fleet" (it will not exit Chat and return to Editor).
        if self.chat_mode() {
            self.set_chat_mode(false, _window, cx);
            self.chrome.fleet_mode = true;
        } else {
            self.chrome.fleet_mode = !self.chrome.fleet_mode;
        }
        if self.chrome.fleet_mode {
            self.seed_fleet_cells(cx);
            // Default left column of formation is herd. After that, you can switch using the rail explorer/Todo.
            self.chrome.show_left = true;
            if !self.active_session_mut().todo_panel.read(cx).open {
                self.chrome.show_herd = true;
            }
            self.ensure_fleet_clock(cx); // Prevent relative time (start/input) from becoming obsolete
        }
        cx.notify();
    }

    /// A 30-second clock that keeps the relative time display ("N minutes ago") of formation / herd from becoming obsolete. only as long as one is visible
    /// When both are closed, it will self-stop at the next tick (Keep the idle budget. Prevent multiple activations with `fleet_clock`).
    pub(crate) fn ensure_fleet_clock(&mut self, cx: &mut Context<Self>) {
        if self.chrome.fleet_clock {
            return;
        }
        self.chrome.fleet_clock = true;
        cx.spawn(async move |workspace, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(30))
                .await;
            let keep_running = workspace.update(cx, |workspace, cx| {
                if workspace.window_active
                    && (workspace.chrome.fleet_mode || workspace.chrome.show_herd)
                {
                    cx.notify();
                    true
                } else {
                    workspace.chrome.fleet_clock = false;
                    false
                }
            });
            if !matches!(keep_running, Ok(true)) {
                break;
            }
        })
        .detach();
    }

    /// Automatically arrange the formation grid in space units of **current repository**. original working directory
    /// (IntegrationSpace) is also listed (do not confuse the protection of Git with the displayability).
    ///
    /// **Do not mix other repositories open on rails** (2026-09-12). The formation is "this repository's formation",
    /// + ACP / + Terminal / + Worktree destination is also closed to the active repository. All slot
    ///   When lined up, cells of unrelated projects are lined up (revert `is_integration` in 0.1.15)
    ///   Regression/user report when completely removed).
    ///
    /// Do nothing from the second time onwards for the same repository — the contents will be positive if the user's actions (+/×) are used.
    /// When crossing repositories, collapse the current order and restore the destination order (previously closed cells remain closed).
    pub(crate) fn seed_fleet_cells(&mut self, cx: &App) {
        self.seed_repository_cells(cx);
        // Be sure to place the selected slot tag. Only Task with tags are lined up on stage, so slot on the rail later
        // (Importing external worktree, opening linked worktree with ⌘O, restoring the saved list) is possible if there is no tag.
        // Even when I selected it, nothing appeared in the center (2026-09-29/Nothing appeared even when I pressed import).
        if let Some(space) = self.active_slot().map(|slot| slot.task_space.id.clone()) {
            self.ensure_task_cell(&space);
        }
    }

    /// If there is no Task tag (`FleetPane::Task`) to put on stage, add it.
    pub(crate) fn ensure_task_cell(&mut self, space: &SpaceId) {
        let shown =
            self.chrome.fleet_cells.iter().any(
                |pane| matches!(pane, FleetPane::Task { space: existing } if existing == space),
            );
        if !shown {
            self.chrome.fleet_cells.push(FleetPane::Task {
                space: space.clone(),
            });
        }
    }

    /// Prepare a list of tags for this repository (if you cross repositories, save the previous list and restore or create a list of destinations).
    fn seed_repository_cells(&mut self, cx: &App) {
        let Some(repository) = self.active_repository_key().map(str::to_string) else {
            return;
        };
        if self.chrome.fleet_repository.as_deref() == Some(repository.as_str()) {
            return;
        }
        if let Some(previous) = self.chrome.fleet_repository.take() {
            let cells = std::mem::take(&mut self.chrome.fleet_cells);
            self.chrome.fleet_grids.insert(previous, cells);
        }
        self.chrome.fleet_repository = Some(repository.clone());
        if let Some(stashed) = self.chrome.fleet_grids.remove(&repository) {
            self.chrome.fleet_cells = stashed;
            return;
        }
        self.chrome.fleet_cells = self
            .project_sessions
            .projects
            .iter()
            .filter(|slot| slot.repository_key() == repository)
            .map(|slot| FleetPane::Task {
                space: slot.task_space.id.clone(),
            })
            .collect();
        // For development: Prepare one actual terminal surface for the first Task.
        if std::env::var_os("MYCODER_FLEET_TERM").is_some() {
            if let Some(space) = self.chrome.fleet_cells.iter().find_map(|pane| match pane {
                FleetPane::Task { space } => Some(space.clone()),
                _ => None,
            }) {
                self.chrome.fleet_cells.push(FleetPane::Terminal { space });
            }
        }
        let _ = cx;
    }

    fn add_fleet_cell(&mut self, pane: FleetPane, cx: &mut Context<Self>) {
        self.chrome
            .stage_tabs
            .insert(pane_space(&pane).clone(), pane.clone());
        if !self.chrome.fleet_cells.contains(&pane) {
            self.chrome.fleet_cells.push(pane);
        }
        cx.notify();
    }

    /// Shake one terminal name tag (`TerminalDock` session id). Task terminal/editor area terminal tab (O24)
    /// (do not point to the same PTY twice).
    pub(crate) fn allocate_terminal_id(&mut self) -> u64 {
        let id = self.chrome.next_terminal_id;
        self.chrome.next_terminal_id += 1;
        id
    }

    pub(crate) fn add_terminal_to_selected_task(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self.selected_task_space() else {
            return;
        };
        let Some(index) = self.session_index_for_space(&space) else {
            return;
        };
        let id = self.allocate_terminal_id();
        self.project_sessions.projects[index]
            .session
            .terminal_dock
            .update(cx, |dock, cx| {
                dock.start_session(id, cx);
            });
        self.add_fleet_cell(FleetPane::Shell { space, id }, cx);
    }

    /// Resolve the ACP entity in the cell. Task is fixed to the initial panel and is not linked to the current selection.
    pub(crate) fn fleet_cell_agent(&self, cell: usize) -> Option<Entity<AgentPanel>> {
        match self.chrome.fleet_cells.get(cell)? {
            FleetPane::Agent { panel, .. } => Some(panel.clone()),
            FleetPane::Task { space } => self.session_index_for_space(space).and_then(|index| {
                self.project_sessions.projects[index]
                    .session
                    .fleet_agents
                    .first()
                    .cloned()
            }),
            _ => None,
        }
    }

    #[allow(dead_code)] // Removed the entrance by making 2026-07-24 a single choice (the function is retained)
    fn add_editor_to_selected_task(&mut self, cx: &mut Context<Self>) {
        if let Some(space) = self.selected_task_space() {
            self.add_fleet_cell(FleetPane::Editor { space }, cx);
        }
    }

    #[allow(dead_code)] // Removed the entrance by making 2026-07-24 a single choice (the function is retained)
    fn add_diff_to_selected_task(&mut self, cx: &mut Context<Self>) {
        if let Some(space) = self.selected_task_space() {
            if let Some(index) = self.session_index_for_space(&space) {
                self.refresh_git_status_for(index, cx);
                self.activate_review(index, cx);
            }
            self.add_fleet_cell(FleetPane::Diff { space }, cx);
        }
    }

    #[allow(dead_code)] // Removed the entrance by making 2026-07-24 a single choice (the function is retained)
    fn add_tests_to_selected_task(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self.selected_task_space() else {
            return;
        };
        if let Some(index) = self.session_index_for_space(&space) {
            self.project_sessions.projects[index]
                .session
                .tests_dock
                .update(cx, |dock, cx| {
                    dock.ensure_active(cx);
                });
        }
        self.add_fleet_cell(FleetPane::Tests { space }, cx);
    }

    /// Review gate: Do not change worktree merge-tree Find conflict first in preview.
    pub(crate) fn review_task_for_merge(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        let Some(task_index) = self.session_index_for_space(&space) else {
            return;
        };
        let task = &self.project_sessions.projects[task_index];
        let Some(branch) = task.branch.clone().or_else(|| task.worktree_branch.clone()) else {
            return;
        };
        // The integration destination is selected in the same way as + Task, Captain, and sidebar (main work tree is prioritized/O21).
        // If slot is found first and is treated as an integration destination, it will be mistaken as linked worktree opened with ⌘O.
        let key = task.repository_key().to_string();
        let Some(integration) = self
            .integration_slot_for(&key)
            .and_then(|index| self.project_sessions.projects.get(index))
        else {
            self.push_toast(
                i18n::t!("fleet.toast_no_integration_space").into(),
                self.accent(),
                cx,
            );
            return;
        };
        let host = integration.worktree.host().clone();
        let root = integration.worktree.root().to_path_buf();
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::preview_merge_on(host.as_ref(), &root, &branch) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| match result {
                Ok(preview) if preview.clean => {
                    workspace.transition_task_space(
                        task_index,
                        TaskPhase::MergeReady,
                        "merge_preview_clean",
                        Some("Conflict Radar: clean"),
                        cx,
                    );
                    workspace.push_toast(
                        i18n::t!("fleet.toast_radar_clean").into(),
                        workspace.accent(),
                        cx,
                    );
                }
                Ok(preview) => {
                    workspace.transition_task_space(
                        task_index,
                        TaskPhase::ChangesRequested,
                        "merge_preview_conflict",
                        Some(&preview.detail),
                        cx,
                    );
                    workspace.push_toast(
                        SharedString::from(format!("Conflict Radar: {}", preview.detail)),
                        workspace.accent(),
                        cx,
                    );
                }
                Err(error) => workspace.push_toast(
                    SharedString::from(i18n::t!("fleet.toast_merge_preview_failed", "error" => format!("{error:#}"))),
                    workspace.accent(),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Only explicit operations update IntegrationSpace. dirty / conflict is rejected at the project layer.
    pub(crate) fn integrate_task(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        let Some(task_index) = self.session_index_for_space(&space) else {
            return;
        };
        let task = &self.project_sessions.projects[task_index];
        if task.task_space.phase != TaskPhase::MergeReady {
            return;
        }
        let Some(branch) = task.branch.clone().or_else(|| task.worktree_branch.clone()) else {
            return;
        };
        // The method of selecting the integration destination is the same as `review_task_for_merge` (main work tree is given priority).
        let key = task.repository_key().to_string();
        let Some(integration_index) = self.integration_slot_for(&key) else {
            return;
        };
        let integration = &self.project_sessions.projects[integration_index];
        let host = integration.worktree.host().clone();
        let root = integration.worktree.root().to_path_buf();
        // The reason for refusing the change at hand before will be removed because it will be re-integrated (if it is refused again, it will be added again).
        self.chrome.task_integration_blocked.remove(&space);
        self.transition_task_space(
            task_index,
            TaskPhase::Integrating,
            "integration_started",
            None,
            cx,
        );
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::integrate_branch_on(host.as_ref(), &root, &branch) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| match result {
                Ok(head_oid) => {
                    workspace.chrome.task_conflicts.remove(&space);
                    if let Some(slot) = workspace
                        .project_sessions
                        .projects
                        .get_mut(integration_index)
                    {
                        slot.task_space.head_oid = Some(head_oid);
                    }
                    workspace.persist_task_space(integration_index, cx);
                    workspace.transition_task_space(
                        task_index,
                        TaskPhase::Integrated,
                        "integration_succeeded",
                        None,
                        cx,
                    );
                    workspace.refresh_git_status_for(integration_index, cx);
                    workspace.push_toast(
                        i18n::t!("fleet.toast_integrated").into(),
                        workspace.accent(),
                        cx,
                    );
                }
                Err(error) => {
                    // If you refuse due to changes at the destination, use your own words naming the file (action-needed card)
                    // Leave the same reason for the event of 1 line/News/ledger/2026-10-03).
                    let blocking = error.downcast_ref::<project::BlockingLocalChanges>();
                    let summary =
                        blocking.map_or_else(|| format!("{error:#}"), blocked_integration_summary);
                    workspace.transition_task_space(
                        task_index,
                        TaskPhase::MergeReady,
                        "integration_failed",
                        Some(&summary),
                        cx,
                    );
                    if let Some(blocking) = blocking {
                        workspace
                            .chrome
                            .task_integration_blocked
                            .insert(space.clone(), SharedString::from(summary));
                        // Since it takes time to read the named file, issue a failure notice (long).
                        let (text, details) = blocked_integration_toast(blocking);
                        workspace.push_failure_toast(SharedString::from(text), details, cx);
                        return;
                    }
                    // If it's a conflict, remember it and change "Next" to "Fix the conflict" (O19).
                    let text = match error.downcast_ref::<project::MergeConflicts>() {
                        Some(conflicts) => {
                            workspace
                                .chrome
                                .task_conflicts
                                .insert(space.clone(), conflicts.paths.clone());
                            i18n::t!(
                                "fleet.toast_integrate_conflicts",
                                "count" => conflicts.paths.len()
                            )
                        }
                        None => i18n::t!("fleet.toast_integrate_failed", "error" => format!("{error:#}")),
                    };
                    workspace.push_toast(SharedString::from(text), workspace.accent(), cx);
                }
            });
        })
        .detach();
    }

    /// Files that conflicted during integration preview (O19, only while I remember).
    pub(crate) fn task_conflicts(&self, space: &SpaceId) -> Option<&[String]> {
        self.chrome.task_conflicts.get(space).map(Vec::as_slice)
    }

    /// “Fix conflicts” (O19): Forces the agent in Task to integrate into its own worktree and resolve conflicts.
    /// Ask them to resolve and commit. Send it as a human utterance to the current thread (if it is in progress, it will flow after it is finished).
    /// If there is no thread, create a new one. Once fixed, press "Merge" again (start over from the preview).
    pub(crate) fn ask_task_to_resolve_conflicts(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        let Some(index) = self.session_index_for_space(&space) else {
            return;
        };
        let Some(paths) = self.chrome.task_conflicts.remove(&space) else {
            return;
        };
        let repository_id = self.project_sessions.projects[index]
            .task_space
            .repository_id
            .clone();
        let base = self
            .integration_slot_for(&repository_id)
            .and_then(|integration| self.project_sessions.projects.get(integration))
            .and_then(|slot| slot.branch.clone())
            .unwrap_or_else(|| "main".to_string());
        let prompt = conflict_prompt(&base, &paths);
        let panel = self.project_sessions.projects[index]
            .session
            .agent_panel
            .clone();
        let sent = panel.update(cx, |panel, cx| {
            let thread = panel.active_thread();
            panel.send_user_prompt_to(thread, prompt.clone(), cx)
        });
        // The transition to working is done by attaching the existing route (TurnStarted) at the point where the turn started.
        if !sent {
            self.ipc_spawn_into(index, None, Some(prompt), cx);
        }
        let accent = self.accent();
        self.push_toast(
            SharedString::from(i18n::t!("fleet.conflicts_sent", "count" => paths.len())),
            accent,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn session_index_for_space(&self, space: &SpaceId) -> Option<usize> {
        self.project_sessions
            .projects
            .iter()
            .position(|slot| &slot.task_space.id == space)
    }

    fn selected_task_space(&self) -> Option<SpaceId> {
        self.active_slot().map(|slot| slot.task_space.id.clone())
    }

    /// Add independent ACP to selected work location. Do not share existing conversations/composer.
    pub(crate) fn add_fleet_agent(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self.selected_task_space() else {
            return;
        };
        let Some(index) = self.session_index_for_space(&space) else {
            return;
        };
        let panel = cx.new(|cx| AgentPanel::new_task(self.theme.clone(), cx));
        if let Some(storage) = self.persistence.storage.clone() {
            panel.update(cx, |panel, _| {
                panel.set_storage_for_new_pane(storage, space.0.clone())
            });
        }
        cx.subscribe(&panel, Workspace::on_panel_event).detach();
        self.project_sessions.projects[index]
            .session
            .fleet_agents
            .push(panel.clone());
        self.project_sessions.projects[index].session.agent_panel = panel.clone();
        self.update_agent_destination_for(index, cx);
        self.add_fleet_cell(FleetPane::Agent { space, panel }, cx);
    }

    /// Open the created Task on the rail, place it on ledger, and send the request (if the preparation fails, refrain from doing so).
    /// What is returned is TaskSpace (for displaying on stage).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn register_created_task(
        &mut self,
        host: &Arc<dyn host::Host>,
        target: PathBuf,
        branch: String,
        failure: Option<String>,
        prompt: &str,
        task: &FanoutTask,
        parent: Option<SpaceId>,
        cx: &mut Context<Self>,
    ) -> Option<SpaceId> {
        let auto_branch = super::task_creation::auto_branch_plan(task, &branch);
        // Open worktree as space (rail slot) (switch also runs).
        self.open_folder_in_rail(host.clone(), target.clone(), Some(branch), cx);
        let index = self
            .project_sessions
            .projects
            .iter()
            .position(|slot| slot.worktree.root() == target.as_path())?;
        // Start a new thread in AgentPanel of TaskSpace → add Task cells.
        let space_id = self.project_sessions.projects[index].task_space.id.clone();
        if let Some(auto_branch) = auto_branch {
            self.chrome
                .auto_branches
                .insert(space_id.clone(), auto_branch);
        }
        self.chrome.fleet_cells.push(FleetPane::Task {
            space: space_id.clone(),
        });
        if !prompt.trim().is_empty() {
            // `:rocket:` is an emoji (O20·A08).
            let first_line = ui::emoji::expand_shortcodes(prompt.lines().next().unwrap_or(""));
            let title = match &task.title_suffix {
                Some(suffix) => format!("{first_line} · {suffix}"),
                None => first_line,
            };
            self.project_sessions.projects[index].task_space.title = title.into();
        }
        // Cut from another Task branch (O21·A07). If you leave it in ledger, it will appear under the parent in the sidebar. Parentless Task
        // But write the parent (does not inherit the parent and child of Task that was previously in the same folder).
        self.project_sessions.projects[index].task_space.parent = parent;
        self.persist_new_task_space(index, cx);
        self.transition_task_space(index, TaskPhase::Planned, "task_created", None, cx);
        if let Some(error) = failure {
            // Don't send the request and refrain from sending it (send with "Redo preparations"/"Skip and start" O20).
            self.chrome
                .pending_task_prompts
                .insert(space_id.clone(), prompt.to_string());
            if let Some(agent) = &task.agent {
                self.chrome
                    .pending_task_agents
                    .insert(space_id.clone(), agent.clone());
            }
            self.transition_task_space(index, TaskPhase::Failed, "setup_failed", Some(&error), cx);
        } else if !prompt.trim().is_empty() {
            self.ipc_spawn_into(index, task.agent.clone(), Some(prompt.to_string()), cx);
        }
        Some(space_id)
    }

    /// Arrange Task cut with fan-out on the stage (up to 3 pieces). If you are outside Fleet, I will guide you with a toast.
    pub(super) fn show_fanout_on_stage(&mut self, spaces: Vec<SpaceId>, cx: &mut Context<Self>) {
        let count = spaces.len();
        self.chrome.stage_pinned = spaces.into_iter().take(3).collect();
        self.chrome.stage_columns = self.chrome.stage_pinned.len().max(2);
        self.save_state(cx);
        let accent = self.accent();
        let text = if self.chrome.fleet_mode {
            i18n::t!("fleet.fanout_created", "count" => count)
        } else {
            let key = Self::shortcut_label_for("workspace::ToggleFleet").unwrap_or_default();
            i18n::t!("fleet.fanout_created_outside", "count" => count, "key" => key)
        };
        self.push_toast(SharedString::from(text), accent, cx);
    }

    /// Is it Task who has failed in preparation and is refraining from making a request? (Put ``Redo preparations'' on the failure card.)
    pub(crate) fn task_waits_for_setup(&self, session_index: usize) -> bool {
        self.project_sessions
            .projects
            .get(session_index)
            .is_some_and(|slot| {
                self.chrome
                    .pending_task_prompts
                    .contains_key(&slot.task_space.id)
            })
    }

    /// "Redo the preparation": Play the preparation script `.worktreeinclude` again, and if it passes, perform the request you had been waiting for.
    /// send. If it fails again, give the reason override and leave it as Failed (O20).
    pub(crate) fn retry_task_setup(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.project_sessions.projects.get(session_index) else {
            return;
        };
        let target = slot.worktree.root().to_path_buf();
        let branch = slot
            .worktree_branch
            .clone()
            .or_else(|| slot.branch.clone())
            .unwrap_or_default();
        let space_id = slot.task_space.id.clone();
        // Read the integration destination (`.worktreeinclude` and the location of the preparation script). host of SSH is outside project
        // Since I can't read it, I run it on host, which is the integration destination, just like when I created it.
        let Some(integration) = self
            .integration_slot_for(slot.repository_key())
            .and_then(|index| self.project_sessions.projects.get(index))
        else {
            return;
        };
        let main = integration.worktree.root().to_path_buf();
        let host = integration.worktree.host().clone();
        self.transition_task_space(session_index, TaskPhase::Planned, "setup_retried", None, cx);
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    project::prepare_task_worktree_on(host.as_ref(), &main, &target, &branch, true)
                })
                .await;
            // Err = The window closed while I was waiting.
            workspace
                .update(cx, |workspace, cx| {
                    let Some(index) = workspace
                        .project_sessions
                        .projects
                        .iter()
                        .position(|slot| slot.task_space.id == space_id)
                    else {
                        return;
                    };
                    match result {
                        Ok(()) => workspace.send_pending_task_prompt(index, cx),
                        Err(error) => workspace.transition_task_space(
                            index,
                            TaskPhase::Failed,
                            "setup_failed",
                            Some(&format!("{error:#}")),
                            cx,
                        ),
                    }
                })
                .ok();
        })
        .detach();
    }

    /// "Skip the preparation and start": Send the requested request without skipping the preparation (O20).
    pub(crate) fn start_task_without_setup(
        &mut self,
        session_index: usize,
        cx: &mut Context<Self>,
    ) {
        self.transition_task_space(session_index, TaskPhase::Planned, "setup_skipped", None, cx);
        self.send_pending_task_prompt(session_index, cx);
    }

    /// Send the pending request to that Task thread (if there is none, do nothing).
    fn send_pending_task_prompt(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let Some(space_id) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.task_space.id.clone())
        else {
            return;
        };
        let Some(prompt) = self.chrome.pending_task_prompts.remove(&space_id) else {
            return;
        };
        if self.project_sessions.projects[session_index]
            .task_space
            .phase
            == TaskPhase::Failed
        {
            self.transition_task_space(
                session_index,
                TaskPhase::Planned,
                "setup_retried",
                None,
                cx,
            );
        }
        let agent = self.chrome.pending_task_agents.remove(&space_id);
        if !prompt.trim().is_empty() {
            self.ipc_spawn_into(session_index, agent, Some(prompt), cx);
        }
        // If it is the line breakdown proposal of Captain, the delegation statement has been passed (R09).
        self.finish_held_proposal_row(&space_id, cx);
        cx.notify();
    }

    /// First conductor of Fleet (FLEET §3.0-4): **Only once at the moment when the second Task stands**
    /// Say, ``Look at the parallel running Fleet (⌘⇧M).'' If you are already in Fleet, don't tell me (I won't tell you what I can see).
    /// Once you issue it, go to settings and write `fleet_hint_seen` and never issue it again — this is a one-time guide.
    pub(crate) fn hint_fleet_mode_once(&mut self, cx: &mut Context<Self>) {
        if self.chrome.fleet_mode || settings::get(cx).fleet_hint_seen {
            return;
        }
        let tasks = self
            .project_sessions
            .projects
            .iter()
            .filter(|slot| !slot.task_space.is_integration())
            .count();
        if tasks < 2 {
            return; // The first run is not a “parallel run”
        }
        let result = settings::set_user_value(cx, "fleet_hint_seen", serde_json::Value::Bool(true));
        self.report_settings_save(result, cx);
        let key = Self::shortcut_label_for("workspace::ToggleFleet").unwrap_or_default();
        let accent = self.accent();
        self.push_toast(
            SharedString::from(i18n::t!("fleet.mode_hint", "key" => key)),
            accent,
            cx,
        );
    }

    pub(crate) fn close_fleet_cell(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.chrome.fleet_cells.len() {
            return;
        }
        // Do not mislead people into thinking that "closed = stopped" (user report "remains moving in the background").
        // It is correct behavior to erase it from the screen while running, so **say so** without erasing it.
        let still_running = self
            .fleet_cell_agent(index)
            .is_some_and(|panel| panel.read(cx).has_running_thread());
        self.chrome.fleet_cells.remove(index);
        self.chrome.fleet_cell_menu = None;
        if still_running {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!("fleet.closed_still_running")),
                accent,
                cx,
            );
        }
        cx.notify();
    }

    /// Remove the disappeared cell TaskSpace from the grid (cleanup after worktree is deleted).
    pub(crate) fn remove_fleet_cells_for(&mut self, space: &SpaceId) {
        // Also remove it from the list of other collapsed repositories (do not display the disappeared worktree when you return).
        for cells in self.chrome.fleet_grids.values_mut() {
            cells.retain(|pane| pane_space(pane) != space);
        }
        let mut index = 0;
        while index < self.chrome.fleet_cells.len() {
            if self.space_of_cell(index).as_ref() == Some(space) {
                self.chrome.fleet_cells.remove(index);
            } else {
                index += 1;
            }
        }
    }

    /// Cell → its TaskSpace (all surface have the same shape, so fold them into one place).
    pub(crate) fn space_of_cell(&self, index: usize) -> Option<SpaceId> {
        self.chrome.fleet_cells.get(index).map(pane_space).cloned()
    }

    pub(crate) fn open_fleet_cell_menu(
        &mut self,
        cell: usize,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.chrome.fleet_cell_menu = Some(FleetCellMenuState { cell, position });
        cx.notify();
    }

    pub(crate) fn close_fleet_cell_menu(&mut self, cx: &mut Context<Self>) {
        if self.chrome.fleet_cell_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Stop a running agent (from ⋯ in the formation cell). interrupted is the same route as esc on the Agent panel.
    fn stop_fleet_cell_agents(&mut self, cell: usize, cx: &mut Context<Self>) {
        let Some(panel) = self.fleet_cell_agent(cell) else {
            return;
        };
        let stopped = panel.update(cx, |panel, cx| panel.cancel_all_turns(cx));
        let accent = self.accent();
        let message = if stopped > 0 {
            i18n::t!("fleet.stopped_agents", "n" => stopped)
        } else {
            i18n::t!("fleet.no_running_agent")
        };
        self.push_toast(SharedString::from(message), accent, cx);
        self.chrome.fleet_cell_menu = None;
        cx.notify();
    }

    /// End Task (middle of cleanup). Stop the agent, drop ledger to `archived`, and remove the cell.
    /// **Keep worktree on disk as is** — You can go back later by tracing the history/branches.
    fn archive_fleet_cell_task(&mut self, cell: usize, cx: &mut Context<Self>) {
        let session_index = self
            .space_of_cell(cell)
            .and_then(|space| self.session_index_for_space(&space));
        let Some(session_index) = session_index else {
            return;
        };
        for panel in &self
            .project_sessions
            .session(session_index)
            .expect("session index")
            .fleet_agents
        {
            panel.update(cx, |panel, cx| panel.cancel_all_turns(cx));
        }
        self.transition_task_space(
            session_index,
            TaskPhase::Archived,
            "task_archived",
            None,
            cx,
        );
        self.chrome.fleet_cell_menu = None;
        self.close_fleet_cell(cell, cx);
        let accent = self.accent();
        self.push_toast(
            SharedString::from(i18n::t!("fleet.task_archived")),
            accent,
            cx,
        );
    }

    /// Delete worktree (+optional branch) (at the bottom of cleanup). Confirmation dialog same as rail menu →
    /// Since it is delegated to the same deletion implementation, it is guaranteed that ``the same thing will happen no matter where you delete it.''
    /// **Do not close cells here** — Avoid cells disappearing even if canceled in a dialog.
    /// slot that actually disappeared is via `delete_slot_worktree_impl` → `remove_project_slot`
    /// lanes and the cell also falls to "TaskSpace is closed".
    fn delete_fleet_cell_worktree(
        &mut self,
        cell: usize,
        also_branch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_index = self
            .space_of_cell(cell)
            .and_then(|space| self.session_index_for_space(&space));
        let Some(session_index) = session_index else {
            return;
        };
        self.chrome.fleet_cell_menu = None;
        self.request_worktree_delete(session_index, also_branch, window, cx);
    }

    /// Formation cell cleanup menu (⋯). **This one is the answer to "What does x do?"**
    /// Write the subtitle ``What will remain'' on each line, and arrange them from top to bottom in decreasing order of what remains. The destructive lower two steps are double-confirmed.
    pub(crate) fn render_fleet_cell_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.chrome.fleet_cell_menu.as_ref()?;
        let cell = menu.cell;
        if cell >= self.chrome.fleet_cells.len() {
            return None;
        }
        let position = menu.position;
        let theme = self.theme.clone();
        let session_index = self
            .space_of_cell(cell)
            .and_then(|space| self.session_index_for_space(&space));
        let running = self
            .fleet_cell_agent(cell)
            .is_some_and(|panel| panel.read(cx).has_running_thread());
        // Descendant Task (O21·A07). Let's rest/cleanup Ru is every child.
        let family: Vec<SpaceId> = self
            .space_of_cell(cell)
            .map(|space| {
                let mut family = vec![space.clone()];
                family.extend(self.task_descendants(&space));
                family
            })
            .unwrap_or_default();
        let children = family.len().saturating_sub(1);
        // Agents that can be put to rest (quiet and can take over the conversation/manual rest for O21). Also count the child Task.
        let sleepable: usize = family
            .iter()
            .filter_map(|space| self.session_index_for_space(space))
            .map(|index| self.stoppable_agents_in(index, cx))
            .sum();
        // If it is not worktree (linked), the deletion stage will not be issued — the safe side will not allow main to be deleted.
        let is_worktree = session_index
            .and_then(|index| self.project_sessions.projects.get(index))
            .is_some_and(|slot| slot.worktree_branch.is_some());
        let (bg2, bg3, border, fg0, fg1, fg2, err) = (
            theme.bg2,
            theme.bg3,
            theme.border,
            theme.fg0,
            theme.fg1,
            theme.fg2,
            theme.err,
        );

        // 1 line = icon + title + **subtitle (what remains)**. danger is hover in red and armed is the confirmation text.
        let make_row = move |row_id: &'static str,
                             icon: &'static str,
                             title: SharedString,
                             subtitle: SharedString,
                             danger: bool,
                             armed: bool| {
            let base = if armed { err } else { fg1 };
            div()
                .id(row_id)
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(5.))
                .text_color(base)
                .cursor_pointer()
                .hover(move |style| {
                    if danger {
                        style.bg(bg3).text_color(err)
                    } else {
                        style.bg(bg3).text_color(fg0)
                    }
                })
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(if armed { err } else { fg2 })
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().text_size(px(12.)).child(title))
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(if armed { err } else { fg2 })
                                .child(subtitle),
                        ),
                )
        };

        let mut menu_box = div()
            .absolute()
            .left(position.x - px(240.))
            .top(position.y + px(6.))
            .w(px(276.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(4.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(2.))
                    .text_size(px(9.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(fg2)
                    .child(SharedString::from(i18n::t!("fleet.cleanup_title"))),
            )
            .child(
                make_row(
                    "fleet-menu-close",
                    "✕",
                    SharedString::from(i18n::t!("fleet.cleanup_close")),
                    SharedString::from(i18n::t!("fleet.cleanup_close_sub")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.close_fleet_cell(cell, cx)),
                ),
            );

        if running {
            menu_box = menu_box.child(
                make_row(
                    "fleet-menu-stop",
                    "■",
                    SharedString::from(i18n::t!("fleet.cleanup_stop")),
                    SharedString::from(i18n::t!("fleet.cleanup_stop_sub")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.stop_fleet_cell_agents(cell, cx)),
                ),
            );
        }

        // Quiet (O21): Stops a quiet agent to free up memory. The conversation remains, and the next time you send it, it will continue.
        if let Some(session_index) = session_index.filter(|_| sleepable > 0) {
            let subtitle = if children > 0 {
                i18n::t!(
                    "fleet.cleanup_sleep_family_sub",
                    "count" => sleepable,
                    "children" => children
                )
            } else {
                i18n::t!("fleet.cleanup_sleep_sub", "count" => sleepable)
            };
            menu_box = menu_box.child(
                make_row(
                    "fleet-menu-sleep",
                    "☾",
                    SharedString::from(i18n::t!("fleet.cleanup_sleep")),
                    SharedString::from(subtitle),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.close_fleet_cell_menu(cx);
                        this.rest_task_family(session_index, cx);
                    }),
                ),
            );
        }
        // cleanup for each child Task (O21/A07): Open the cleanup screen with this Task and its descendants marked.
        if children > 0 {
            let marked = family.clone();
            menu_box = menu_box.child(
                make_row(
                    "fleet-menu-cleanup-family",
                    "↳",
                    SharedString::from(i18n::t!("fleet.cleanup_family")),
                    SharedString::from(i18n::t!(
                        "fleet.cleanup_family_sub",
                        "children" => children
                    )),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.close_fleet_cell_menu(cx);
                        this.cleanup_selected_tasks(&marked, window, cx);
                    }),
                ),
            );
        }

        menu_box = menu_box.child(div().h(px(1.)).bg(border).my(px(2.))).child(
            make_row(
                "fleet-menu-archive",
                "🗄",
                SharedString::from(i18n::t!("fleet.cleanup_archive")),
                SharedString::from(i18n::t!("fleet.cleanup_archive_sub")),
                false,
                false,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.archive_fleet_cell_task(cell, cx)),
            ),
        );

        // The second stage of deletion is passed to a **confirmation dialog** (which lets git count and show you what you will lose).
        if is_worktree {
            menu_box = menu_box.child(
                make_row(
                    "fleet-menu-remove-worktree",
                    "🗂",
                    SharedString::from(i18n::t!("fleet.cleanup_remove_worktree")),
                    SharedString::from(i18n::t!("fleet.cleanup_remove_worktree_sub")),
                    true,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.delete_fleet_cell_worktree(cell, false, window, cx);
                    }),
                ),
            );
            menu_box = menu_box.child(
                make_row(
                    "fleet-menu-delete-branch",
                    "🗑",
                    SharedString::from(i18n::t!("fleet.cleanup_delete_branch")),
                    SharedString::from(i18n::t!("fleet.cleanup_delete_branch_sub")),
                    true,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.delete_fleet_cell_worktree(cell, true, window, cx);
                    }),
                ),
            );
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_fleet_cell_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.close_fleet_cell_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }

    /// Close the agent (thread). Task cell is surface of worktree, so keep it.
    pub(crate) fn close_agent(
        &mut self,
        panel: &Entity<AgentPanel>,
        thread: usize,
        cx: &mut Context<Self>,
    ) {
        panel.update(cx, |panel, cx| panel.close_thread(thread, cx));
        cx.notify();
    }

    /// Put the agent in the left Fleet column on the grid (if it doesn't exist, add a cell) → move it to that cell (M14).
    /// Tap always responds, and cells closed with × can be restored from here.
    ///
    /// **Do not change the number of columns** (This has been the rule since 2026-07-27's report that the screen automatically goes full screen). How many pieces should I display on the stage?
    /// It only belongs to the explicit operations of ⌘⇧1/2/3 and ⤢, and the only tap on the list is ``Make that Task the stage selection.''
    pub(crate) fn reveal_agent_in_fleet(
        &mut self,
        space: usize,
        thread: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(space) else {
            return;
        };
        // IntegrationSpace (main) can also be sent to cell (2026-07-24 "Protection" toast has been removed as pointed out by the user.
        // What we really need to protect is to deny the transition between Git = integrated radar + human gate and ledger, not to police the screen).
        let space_id = slot.task_space.id.clone();
        let session = self.project_sessions.session(space).expect("session index");
        let target = if session.fleet_agents.first() == Some(&session.agent_panel) {
            FleetPane::Task {
                space: space_id.clone(),
            }
        } else {
            FleetPane::Agent {
                space: space_id.clone(),
                panel: session.agent_panel.clone(),
            }
        };
        if let Some(session) = self.project_sessions.session(space) {
            session
                .agent_panel
                .update(cx, |panel, cx| panel.focus_thread(thread, cx));
        }
        self.switch_project(space, window, cx);
        let index = match self
            .chrome
            .fleet_cells
            .iter()
            .position(|pane| pane == &target)
        {
            Some(index) => index,
            None => {
                self.chrome.fleet_cells.push(target);
                self.chrome.fleet_cells.len() - 1
            }
        };
        // Don't close side panes that are open with wide cards (such as bridge formation charts) — only bring the person you're talking to.
        if !self.stage_card_is_wide() || self.stage_side(&space_id).is_none() {
            self.chrome
                .stage_tabs
                .insert(space_id, self.chrome.fleet_cells[index].clone());
        }
        cx.notify();
    }

    fn set_graph_view(&mut self, view: GraphView, cx: &mut Context<Self>) {
        self.chrome.graph_view = view;
        cx.notify();
    }

    /// 1 TaskSpace = 1 lineage branch. Multiple AgentRun in Task roll up to the most important runtime state,
    /// Normal View thread on main is not incorrectly rendered as a "branch of another worktree".
    fn fleet_lanes(&self, cx: &App) -> Vec<FleetLane> {
        let mut lanes = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if Some(slot.repository_key()) != self.active_repository_key()
                || slot.task_space.is_integration()
            {
                continue;
            }
            if slot.task_space.phase == TaskPhase::Archived {
                continue; // Archived information is not displayed in graphs/cells (middle of 3 layers/2026-07-24)
            }
            let Some(session) = self.project_sessions.session(index) else {
                continue;
            };
            let branch = slot
                .branch
                .clone()
                .or_else(|| slot.worktree_branch.clone())
                .map(SharedString::from);
            let statuses = session.agent_statuses(cx);
            let (thread_index, representative) = statuses
                .iter()
                .enumerate()
                .max_by_key(|(_, (_, _, status))| status.activity.urgency())
                .map(|(index, (_, _, status))| (index, Some(status)))
                .unwrap_or((0, None));
            let runtime_activity = representative
                .map(|status| status.activity)
                .unwrap_or(agent_panel::ThreadActivity::Idle);
            let activity = match slot.task_space.phase {
                TaskPhase::Working => agent_panel::ThreadActivity::Working,
                TaskPhase::Blocked => agent_panel::ThreadActivity::Blocked,
                TaskPhase::ReviewReady | TaskPhase::MergeReady | TaskPhase::Integrated => {
                    agent_panel::ThreadActivity::Done { interrupted: false }
                }
                TaskPhase::ChangesRequested | TaskPhase::Failed => {
                    agent_panel::ThreadActivity::Done { interrupted: true }
                }
                _ => runtime_activity,
            };
            lanes.push(FleetLane {
                space_index: index,
                thread_index,
                branch,
                color: slot.color,
                activity,
                name: slot.task_space.title.clone(),
                agent: representative
                    .map(|status| status.agent.clone())
                    .unwrap_or_else(|| SharedString::from("Agent")),
                tokens_used: statuses
                    .iter()
                    .map(|(_, _, status)| status.tokens_used)
                    .sum(),
                tokens_max: statuses
                    .iter()
                    .map(|(_, _, status)| status.tokens_max)
                    .sum(),
                integrated: slot.task_space.phase == TaskPhase::Integrated,
                has_commits: matches!(
                    (&slot.task_space.base_oid, &slot.task_space.head_oid),
                    (Some(base), Some(head)) if base != head
                ),
            });
        }
        lanes
    }

    /// Fleet body (FLEET §3): Rail | Left column (Task list) | Center (column number toggle + lineage band + stage + lower tier).
    ///
    /// The left column is selected using the same exclusion rule as solo (2026-07-27). Previously, it was herd, so
    /// While in formation, pressing Explorer / git / Todo / ⚙ on the rail only changes the status and nothing appears.
    /// The menu on the left was completely unusable. Only the default view for formations is posted in herd.
    pub(crate) fn render_fleet(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let mut center = div().flex_1().flex().flex_col().min_w_0().bg(theme.bg1);
        if self.chrome.show_settings {
            // ⚙ also occupies the center of the formation (same treatment as render_center in solo).
            let view = self.chrome.settings_view.clone();
            let accent = self.accent();
            view.update(cx, |view, _| {
                view.set_visuals(self.theme.clone(), self.theme_base.clone(), accent)
            });
            center = center.child(div().flex_1().min_h_0().child(view));
        } else {
            center = center
                .child(self.render_lineage_graph(cx))
                .child(self.render_fleet_grid(cx));
        }
        center = center.child(self.render_fleet_bottom(cx));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.render_rail(cx))
            .when(self.chrome.show_left, |element| {
                element.child(self.render_fleet_left_column(window, cx))
            })
            .child(center)
            .into_any_element()
    }

    /// Left column of the formation. todo / If Explorer is open, it is, otherwise herd (default for formation).
    /// solo has the same priority as `render_center`, so the rail icon has the same meaning in both modes.
    fn render_fleet_left_column(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.active_session().todo_panel.read(cx).open {
            self.render_todo_board(cx)
        } else if !self.chrome.show_herd {
            self.render_explorer(window, cx).into_any_element()
        } else {
            self.render_fleet_sidebar(window, cx)
        }
    }

    // ── lineage graph (M14 #4, most important visual, native drawing) ──

    /// 1 row above the stage: "lineage" + obi (Task name/click to go to stage) + row number toggle + entrance to formation map (bridge).
    /// The formation map itself (hub/fan/tree/card) lives in the side pane of the bridge — stacked vertically on the stage.
    /// The card is crushed (2026-09-20).
    fn render_graph_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(30.))
            .px(px(12.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg2)
                    .child(i18n::t!("fleet.lineage")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(self.render_lineage_strip(cx)),
            )
            .child(self.render_stage_columns(cx))
            .child(
                div()
                    .id("graph-open-formation")
                    .flex_none()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(5.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg1))
                    .child("⚑")
                    .child(SharedString::from(i18n::t!("fleet.formation")))
                    .tooltip(Tooltip::text(
                        i18n::t!("fleet.formation_tip", "key" => keymap_core::keystroke_label("cmd-shift-g")),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.toggle_formation(window, cx)),
                    ),
            )
    }

    /// Formation diagram display switching chip (hub/sector/tree/card). Arrange them by heading in the formation pane.
    pub(super) fn render_graph_view_chips(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let theme = self.theme.clone();
        let current = self.chrome.graph_view;
        [
            (GraphView::Hub, i18n::t!("fleet.graph_hub")),
            (GraphView::Fan, i18n::t!("fleet.graph_fan")),
            (GraphView::Tree, i18n::t!("fleet.graph_tree")),
            (GraphView::Card, i18n::t!("fleet.graph_card")),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (view, label))| {
            let on = view == current;
            div()
                .id(("graph-view", index))
                .flex_none()
                .px(px(7.))
                .h(px(18.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .text_size(px(10.))
                .when(on, |element| element.bg(theme.bg2))
                .text_color(if on { theme.fg0 } else { theme.fg2 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg2).text_color(theme.fg1))
                .child(SharedString::from(label))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.set_graph_view(view, cx)),
                )
                .into_any_element()
        })
        .collect()
    }

    /// The main body of the formation diagram (the selected display). The side pane of the bridge calls.
    pub(super) fn render_formation(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let lanes = self.fleet_lanes(cx);
        match self.chrome.graph_view {
            GraphView::Card => self.render_graph_cards(&lanes, cx),
            GraphView::Hub => self.render_graph_hub(&lanes, cx),
            GraphView::Tree => self.render_graph_scene(self.tree_scene(&lanes), cx),
            GraphView::Fan => self.render_graph_scene(self.radial_scene(&lanes), cx),
        }
    }

    /// The fan (lineage) layout. Branches leave the trunk at the fork point, flatten at the elbow, pass through commit beads, and reach the tip.
    /// The main stream has a merge wait tail of 3 commits + dashed line, and the completed branch draws a merge curve that returns to main.
    fn radial_scene(&self, lanes: &[FleetLane]) -> GraphScene {
        let count = lanes.len().max(1);
        let main_y = 0.13_f32;
        let trunk_start_x = 0.03_f32;
        let split_x = 0.17_f32;
        let lane_left = split_x + 0.15; // x where branches become horizontal (elbow)
        let tip_x = 0.50_f32;
        let trunk_end_x = 0.86_f32;
        let (row_top, row_span) = (0.30_f32, 0.60_f32);
        let mut branches = Vec::new();
        for (index, lane) in lanes.iter().enumerate() {
            let yf = row_top + (index as f32 + 0.5) / count as f32 * row_span;
            let idle = matches!(lane.activity, agent_panel::ThreadActivity::Idle);
            // idle is not committed and places two hollow bead in the horizontal section during broken line/operation.
            let beads = if idle || !lane.has_commits {
                Vec::new()
            } else {
                vec![((lane_left + tip_x) / 2.0, yf)]
            };
            // Finished branches draw a merge curve back into the trunk (mock "⤳ main"). Merge to the right of the label band.
            let merge = if lane.integrated {
                Some((0.80_f32, main_y))
            } else {
                None
            };
            branches.push(GraphBranch {
                split: (split_x, main_y),
                control1: (split_x + 0.06, main_y),
                control2: (lane_left - 0.05, yf),
                elbow: (lane_left, yf),
                tip: (tip_x, yf),
                beads,
                merge,
                color: lane.color,
                activity: lane.activity,
                dashed: idle,
                name: lane.name.clone(),
                branch: lane.branch.clone(),
                agent: lane.agent.clone(),
                space: lane.space_index,
                thread: lane.thread_index,
            });
        }
        // One anchor representing the Task's base_oid. Do not fabricate three commits just because the history length is unknown.
        let base_commits = vec![((trunk_start_x + split_x) / 2.0, main_y)];
        GraphScene {
            branches,
            main_y,
            trunk_start_x,
            trunk_split_x: split_x,
            trunk_end_x,
            base_commits,
            head_label: (trunk_end_x + 0.006, main_y),
            root: None,
            caption: None,
            labels_below: false,
        }
    }

    /// The tree layout. A short vertical trunk descends from the root, then branches fan downward to each node (tip).
    /// Labels are centered under the node; above the root show a caption "base · N agents in parallel".
    fn tree_scene(&self, lanes: &[FleetLane]) -> GraphScene {
        let count = lanes.len().max(1);
        let root = (0.5_f32, 0.16_f32);
        let split = (0.5_f32, 0.34_f32);
        let node_y = 0.72_f32;
        let mid_y = (split.1 + node_y) / 2.0;
        let (col_left, col_span) = (0.12_f32, 0.76_f32);
        let mut branches = Vec::new();
        for (index, lane) in lanes.iter().enumerate() {
            let xf = col_left + (index as f32 + 0.5) / count as f32 * col_span;
            let idle = matches!(lane.activity, agent_panel::ThreadActivity::Idle);
            let beads = if idle || !lane.has_commits {
                Vec::new()
            } else {
                vec![(xf, node_y - 0.13)]
            };
            branches.push(GraphBranch {
                split,
                control1: (split.0, mid_y),
                control2: (xf, mid_y),
                elbow: (xf, node_y), // the tree has no horizontal segment (elbow == tip)
                tip: (xf, node_y),
                beads,
                merge: None, // the tree does not draw merges
                color: lane.color,
                activity: lane.activity,
                dashed: idle,
                name: lane.name.clone(),
                branch: lane.branch.clone(),
                agent: lane.agent.clone(),
                space: lane.space_index,
                thread: lane.thread_index,
            });
        }
        let caption = SharedString::from(i18n::t!("fleet.graph_tree_caption", "count" => count));
        GraphScene {
            branches,
            main_y: root.1,
            trunk_start_x: root.0,
            trunk_split_x: split.0,
            trunk_end_x: split.1,
            base_commits: Vec::new(),
            head_label: (0.0, 0.0),
            root: Some(root),
            caption: Some(caption),
            labels_below: true,
        }
    }

    /// Lineage graph (M14 #4). The header switcher toggles fan/tree/card/hub; ⌄ collapses it.
    /// Delegates to `render_graph_scene` (fan/tree), `render_graph_cards`, or `render_graph_hub` per layout.
    fn render_lineage_graph(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex_none()
            .child(self.render_graph_header(cx))
            .into_any_element()
    }

    /// When a node or card in the lineage graph is clicked: switch to that space and focus its thread
    /// (mock focus-follows-agent). Shared by cards and the tips of fan/river/tree layouts.
    fn focus_fleet_agent(
        &mut self,
        space: usize,
        thread: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_project(space, window, cx);
        if let Some(session) = self.project_sessions.session(space) {
            if let Some((panel, thread, _)) = session.agent_statuses(cx).into_iter().nth(thread) {
                self.project_sessions.projects[space].session.agent_panel = panel.clone();
                panel.update(cx, |panel, cx| panel.focus_thread(thread, cx));
            }
        }
        cx.notify();
    }

    /// Render the layout (fan/tree) for real. Draw the trunk, branch spines, and merges (native strokes) on the canvas,
    /// then overlay mainline commits, tip nodes (`activity_dot`), provider badges, and labels.
    /// Canvas and overlay use proportional coordinates against the same body rect, so positions match. Tips are clickable to focus.
    fn render_graph_scene(&self, scene: GraphScene, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let count = scene.branches.len();
        // Fan/river scale with the number of lanes; the tree is fixed. Leave vertical padding to avoid crowding.
        let body_h = if count == 0 {
            76.0
        } else if scene.root.is_some() {
            300.0
        } else {
            (170.0 + count as f32 * 42.0).clamp(230.0, 380.0)
        };

        // Owned geometry passed to the canvas (only spines without SharedString).
        let spines: Vec<Spine> = scene
            .branches
            .iter()
            .map(|branch| Spine {
                split: branch.split,
                control1: branch.control1,
                control2: branch.control2,
                elbow: branch.elbow,
                tip: branch.tip,
                merge: branch.merge,
                color: branch.color,
                dashed: branch.dashed,
            })
            .collect();
        let trunk_color = theme.fg2;
        let main_y = scene.main_y;
        let trunk_start_x = scene.trunk_start_x;
        let trunk_split_x = scene.trunk_split_x;
        let trunk_end_x = scene.trunk_end_x;
        let root = scene.root;

        let graph_canvas = canvas(
            move |_bounds, _window, _cx| {},
            move |bounds, _prepaint, window, _cx| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let origin_x = f32::from(bounds.origin.x);
                let origin_y = f32::from(bounds.origin.y);
                let at =
                    |xf: f32, yf: f32| point(px(origin_x + xf * width), px(origin_y + yf * height));
                // ── mainline ──
                if let Some(root_pt) = root {
                    // Tree: short vertical trunk from root to split (all branches share the split).
                    if let Some(first) = spines.first() {
                        let mut trunk = PathBuilder::stroke(px(2.5));
                        trunk.move_to(at(root_pt.0, root_pt.1));
                        trunk.line_to(at(first.split.0, first.split.1));
                        if let Ok(path) = trunk.build() {
                            window.paint_path(path, trunk_color);
                        }
                    }
                } else {
                    // Fan: solid [start, split] plus dashed [split, end] (the tail awaiting integration).
                    let mut solid = PathBuilder::stroke(px(2.5));
                    solid.move_to(at(trunk_start_x, main_y));
                    solid.line_to(at(trunk_split_x, main_y));
                    if let Ok(path) = solid.build() {
                        window.paint_path(path, trunk_color);
                    }
                    let mut dashed = PathBuilder::stroke(px(2.0)).dash_array(&[px(2.0), px(6.0)]);
                    dashed.move_to(at(trunk_split_x, main_y));
                    dashed.line_to(at(trunk_end_x, main_y));
                    if let Ok(path) = dashed.build() {
                        window.paint_path(path, trunk_color.alpha(0.75));
                    }
                }
                // ── spine of each branch (split → cubic → elbow → horizontal → tip) ──
                for spine in &spines {
                    let mut builder = PathBuilder::stroke(px(2.5));
                    if spine.dashed {
                        builder = builder.dash_array(&[px(2.0), px(6.0)]);
                    }
                    builder.move_to(at(spine.split.0, spine.split.1));
                    builder.cubic_bezier_to(
                        at(spine.elbow.0, spine.elbow.1),
                        at(spine.control1.0, spine.control1.1),
                        at(spine.control2.0, spine.control2.1),
                    );
                    if spine.tip != spine.elbow {
                        builder.line_to(at(spine.tip.0, spine.tip.1));
                    }
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, spine.color);
                    }
                    // Finished branch → merge curve into the mainline (fan Done only; sweeps right from the tip back to main).
                    if let Some(merge) = spine.merge {
                        let mut rejoin = PathBuilder::stroke(px(2.5));
                        rejoin.move_to(at(spine.tip.0, spine.tip.1));
                        rejoin.cubic_bezier_to(
                            at(merge.0, merge.1),
                            at(spine.tip.0 + 0.12, spine.tip.1),
                            at(merge.0 - 0.06, merge.1),
                        );
                        if let Ok(path) = rejoin.build() {
                            window.paint_path(path, spine.color);
                        }
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut body = div()
            .relative()
            .flex_none()
            .h(px(body_h))
            .overflow_hidden()
            .child(graph_canvas);

        // Mainline commits (fan only, hollow gray).
        for (xf, yf) in &scene.base_commits {
            body = body.child(
                dot_overlay(*xf, *yf, 9.0, body_h)
                    .bg(theme.bg1)
                    .border_2()
                    .border_color(theme.fg2),
            );
        }

        // main / HEAD labels (fan/river).
        if scene.root.is_none() {
            body = body.child(
                div()
                    .absolute()
                    .left(relative(scene.head_label.0))
                    .top(px(scene.head_label.1 * body_h - 14.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("fleet.graph_main"))),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("fleet.graph_main_sub"))),
                    ),
            );
        }

        // Tree root node plus caption.
        if let Some(root_pt) = scene.root {
            body = body.child(
                dot_overlay(root_pt.0, root_pt.1, 13.0, body_h)
                    .bg(theme.bg1)
                    .border_2()
                    .border_color(theme.fg2),
            );
            if let Some(caption) = scene.caption.clone() {
                body = body.child(
                    div()
                        .absolute()
                        .left(relative(root_pt.0))
                        .ml(px(-130.))
                        .top(px(root_pt.1 * body_h - 30.0))
                        .w(px(260.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child(caption),
                        ),
                );
            }
        }

        // Overlay for each branch: commit bead, tip node (color = attribution, shape = state), provider badge, label.
        for (index, branch) in scene.branches.iter().enumerate() {
            let (space, thread) = (branch.space, branch.thread);
            let bead_d = 9.0;
            for (bxf, byf) in &branch.beads {
                body = body.child(
                    dot_overlay(*bxf, *byf, bead_d, body_h)
                        .bg(theme.bg1)
                        .border_2()
                        .border_color(branch.color),
                );
            }

            let tip_d = 15.0;
            let outer = tip_d + 6.0; // activity_dot has a frame diameter+6; use it to align centers
            body = body.child(
                div()
                    .id(("graph-tip-hit", index))
                    .absolute()
                    .left(relative(branch.tip.0))
                    .ml(px(-outer / 2.0))
                    .top(px(branch.tip.1 * body_h - outer / 2.0))
                    .cursor_pointer()
                    .child(agent_panel::activity_dot(
                        ("graph-tip", index),
                        tip_d,
                        branch.color,
                        branch.activity,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.focus_fleet_agent(space, thread, window, cx)
                        }),
                    ),
            );

            let sub = match &branch.branch {
                Some(name) => SharedString::from(format!(
                    "⎇ {}  ·  {}",
                    name,
                    activity_label(branch.activity)
                )),
                None => activity_label(branch.activity),
            };
            // In the tree, tips line up in one row. If the width per tip is narrower than the sub-label (⎇ branch · state), neighbors overlap,
            // so in narrow cases (bridge pane, many Tasks) show only the name. The tip glyph already conveys the state.
            let lane_width = if self.stage_card_is_wide() {
                self.stage_card_width() * self.chrome.side_pane_ratio
            } else {
                self.stage_card_width()
            } / count.max(1) as f32;
            let sub_fits = !scene.labels_below || lane_width >= 170.0;
            if scene.labels_below {
                // Tree: centered under the node ([badge name] / sub). Click to focus.
                body = body.child(
                    div()
                        .id(("graph-tree-label-hit", index))
                        .absolute()
                        .left(relative(branch.tip.0))
                        .ml(px(-90.))
                        .top(px(branch.tip.1 * body_h + outer / 2.0 + 4.0))
                        .w(px(180.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.))
                        .cursor_pointer()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(agent_panel::agent_badge(branch.agent.as_ref(), 14.0))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .whitespace_nowrap()
                                        .child(branch.name.clone()),
                                ),
                        )
                        .when(sub_fits, |label| {
                            label.child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.fg2)
                                    .whitespace_nowrap()
                                    .child(sub.clone()),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.focus_fleet_agent(space, thread, window, cx)
                            }),
                        ),
                );
            } else {
                // Fan/river: to the right of the tip (badge + name/sub on two lines). Click to focus.
                body = body.child(
                    div()
                        .id(("graph-label-hit", index))
                        .absolute()
                        .left(relative(branch.tip.0))
                        .ml(px(tip_d / 2.0 + 8.0))
                        .top(px(branch.tip.1 * body_h - 15.0))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .cursor_pointer()
                        .child(agent_panel::agent_badge(branch.agent.as_ref(), 15.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .whitespace_nowrap()
                                        .child(branch.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(theme.fg2)
                                        .whitespace_nowrap()
                                        .child(sub),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.focus_fleet_agent(space, thread, window, cx)
                            }),
                        ),
                );
            }
        }

        body.into_any_element()
    }

    /// Hub layout (GraphRAG / hub-and-spoke style). The repository hub sits in the center and agents are placed around it in an ellipse,
    /// connected by thread-colored spokes (dashed when idle). Nodes and labels are clickable to focus. The central node is drawn
    /// after (i.e. on top of) the canvas, so the inner part of the spokes hides behind the hub and appears to radiate from its edge.
    fn render_graph_hub(&self, lanes: &[FleetLane], cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let count = lanes.len().max(1);
        let center = (0.5_f32, 0.5_f32);
        // Fill the bridge side pane (proportional coordinates in both axes). Limit the horizontal radius so that a label
        // (~190px) fits outside the node — the narrower the pane, the taller the ellipse to avoid clipping labels.
        let pane_width = if self.stage_card_is_wide() {
            self.stage_card_width() * self.chrome.side_pane_ratio
        } else {
            self.stage_card_width()
        };
        let rx = ((pane_width / 2.0 - 190.0) / pane_width.max(1.0)).clamp(0.10, 0.30);
        let ry = 0.36_f32;
        // If a Captain is appointed, the center is the Captain (the focus of orchestration); otherwise the repository.
        let captain = settings::get(cx).captain_agent.clone();
        let repo = self
            .active_worktree()
            .and_then(|worktree| {
                worktree
                    .root()
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| i18n::t!("fleet.graph_main"));

        // Position of each agent (clockwise from the top). Owned coordinates shared by canvas and overlay.
        let nodes: Vec<(f32, f32)> = (0..count)
            .map(|index| {
                let theta = -std::f32::consts::FRAC_PI_2
                    + std::f32::consts::TAU * index as f32 / count as f32;
                (center.0 + rx * theta.cos(), center.1 + ry * theta.sin())
            })
            .collect();
        let spokes: Vec<((f32, f32), Hsla, bool)> = lanes
            .iter()
            .enumerate()
            .map(|(index, lane)| {
                (
                    nodes[index],
                    lane.color,
                    matches!(lane.activity, agent_panel::ThreadActivity::Idle),
                )
            })
            .collect();

        let hub_center = center;
        let edges = canvas(
            move |_bounds, _window, _cx| {},
            move |bounds, _prepaint, window, _cx| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let origin_x = f32::from(bounds.origin.x);
                let origin_y = f32::from(bounds.origin.y);
                let at =
                    |xf: f32, yf: f32| point(px(origin_x + xf * width), px(origin_y + yf * height));
                for (pos, color, dashed) in &spokes {
                    let mut spoke = PathBuilder::stroke(px(2.0));
                    if *dashed {
                        spoke = spoke.dash_array(&[px(2.0), px(6.0)]);
                    }
                    spoke.move_to(at(hub_center.0, hub_center.1));
                    spoke.line_to(at(pos.0, pos.1));
                    if let Ok(path) = spoke.build() {
                        window.paint_path(path, *color);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut body = div()
            .relative()
            .w_full()
            .h_full()
            .min_h(px(320.))
            .overflow_hidden()
            .child(edges);

        // Each agent: clickable tip node plus badge/name/state label (pushed outside the center).
        for (index, lane) in lanes.iter().enumerate() {
            let (nx, ny) = nodes[index];
            let (space, thread) = (lane.space_index, lane.thread_index);
            let tip_d = 16.0_f32;
            let outer = tip_d + 6.0;
            body = body.child(
                div()
                    .id(("hub-node", index))
                    .absolute()
                    .left(relative(nx))
                    .ml(px(-outer / 2.0))
                    .top(relative(ny))
                    .mt(px(-outer / 2.0))
                    .cursor_pointer()
                    .child(agent_panel::activity_dot(
                        ("hub-dot", index),
                        tip_d,
                        lane.color,
                        lane.activity,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.focus_fleet_agent(space, thread, window, cx)
                        }),
                    ),
            );

            let sub = match &lane.branch {
                Some(name) => {
                    SharedString::from(format!("⎇ {}  ·  {}", name, activity_label(lane.activity)))
                }
                None => activity_label(lane.activity),
            };
            let name = div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .child(lane.name.clone());
            let sub_line = div()
                .text_size(px(9.5))
                .text_color(theme.fg2)
                .whitespace_nowrap()
                .child(sub);
            // Nodes right of the center get labels on the right, nodes on the left get labels on the left (avoid the central hub).
            let label = if nx >= center.0 {
                div()
                    .id(("hub-label", index))
                    .absolute()
                    .left(relative(nx))
                    .ml(px(tip_d / 2.0 + 8.0))
                    .top(relative(ny))
                    .mt(px(-15.0))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .cursor_pointer()
                    .child(agent_panel::agent_badge(lane.agent.as_ref(), 14.0))
                    .child(div().flex().flex_col().child(name).child(sub_line))
            } else {
                div()
                    .id(("hub-label", index))
                    .absolute()
                    .left(relative(nx))
                    .ml(px(-(168.0 + tip_d / 2.0 + 8.0)))
                    .w(px(168.))
                    .top(relative(ny))
                    .mt(px(-15.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(7.))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .child(name)
                            .child(sub_line),
                    )
                    .child(agent_panel::agent_badge(lane.agent.as_ref(), 14.0))
            };
            body = body.child(label.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.focus_fleet_agent(space, thread, window, cx)
                }),
            ));
        }

        // Central hub (repository). Added last to cover the spokes. The border uses the project color.
        body = body.child(
            div()
                .absolute()
                .left(relative(center.0))
                .ml(px(-78.))
                .top(relative(center.1))
                .mt(px(-28.0))
                .w(px(156.))
                .h(px(56.))
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap(px(2.))
                .rounded(px(12.))
                .bg(theme.bg2)
                .border_1()
                .border_color(accent)
                .child(
                    div()
                        .max_w(px(116.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(SharedString::from(match &captain {
                            Some(_) => format!("⚑ {}", i18n::t!("captain.title")),
                            None => format!("⎇ {repo}"),
                        })),
                )
                .child(
                    div()
                        .max_w(px(142.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(9.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(match &captain {
                            Some(agent) => format!(
                                "{agent} · {}",
                                i18n::t!("fleet.graph_hub_agents", "count" => lanes.len())
                            ),
                            None => i18n::t!("fleet.graph_hub_agents", "count" => lanes.len()),
                        })),
                ),
        );

        body.into_any_element()
    }

    /// Card layout (Cursor style). Left base node → thread-colored curve → readable agent cards.
    /// Finished cards merge into the HEAD node on the right. Curves are drawn on the canvas (using real pixel widths to connect to card edges).
    fn render_graph_cards(&self, lanes: &[FleetLane], cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let body_h = 300.0_f32;
        let count = lanes.len().max(1);
        let card_w = 232.0_f32;
        let base_w = 118.0_f32;
        let head_w = 96.0_f32;
        let node_h = 46.0_f32;
        let base_left = 0.015_f32;
        let card_left = 0.30_f32;
        let head_left = 0.86_f32;
        let (top_pad, gap) = (12.0_f32, 12.0_f32);
        let card_h = (((body_h - 2.0 * top_pad) - (count as f32 - 1.0) * gap) / count as f32)
            .clamp(46.0, 76.0);
        let any_done = lanes.iter().any(|lane| lane.integrated);

        // Determine each card's rect (top) and center yf (curve connection point) first.
        let tops: Vec<f32> = (0..count)
            .map(|i| top_pad + i as f32 * (card_h + gap))
            .collect();
        // Owned edges passed to the canvas (center_yf, color, dashed, finished).
        let edges: Vec<(f32, Hsla, bool, bool)> = lanes
            .iter()
            .enumerate()
            .map(|(i, lane)| {
                (
                    (tops[i] + card_h / 2.0) / body_h,
                    lane.color,
                    matches!(lane.activity, agent_panel::ThreadActivity::Idle),
                    lane.integrated,
                )
            })
            .collect();

        let edge_canvas = canvas(
            move |_bounds, _window, _cx| {},
            move |bounds, _prepaint, window, _cx| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                let origin_x = f32::from(bounds.origin.x);
                let origin_y = f32::from(bounds.origin.y);
                let at =
                    |xf: f32, yf: f32| point(px(origin_x + xf * width), px(origin_y + yf * height));
                let base_right = base_left + base_w / width;
                let card_right = card_left + card_w / width;
                for (center_yf, color, dashed, done) in &edges {
                    let mut builder = PathBuilder::stroke(px(2.5));
                    if *dashed {
                        builder = builder.dash_array(&[px(3.0), px(5.0)]);
                    }
                    let mid = (base_right + card_left) / 2.0;
                    builder.move_to(at(base_right, 0.5));
                    builder.cubic_bezier_to(
                        at(card_left, *center_yf),
                        at(mid, 0.5),
                        at(mid, *center_yf),
                    );
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, *color);
                    }
                    if *done {
                        let mut merge = PathBuilder::stroke(px(2.5));
                        let mid2 = (card_right + head_left) / 2.0;
                        merge.move_to(at(card_right, *center_yf));
                        merge.cubic_bezier_to(
                            at(head_left, 0.5),
                            at(mid2, *center_yf),
                            at(mid2, 0.5),
                        );
                        if let Ok(path) = merge.build() {
                            window.paint_path(path, *color);
                        }
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut body = div()
            .relative()
            .flex_none()
            .h(px(body_h))
            .overflow_hidden()
            .child(edge_canvas);

        // Base node (left, the fork origin).
        body = body.child(
            div()
                .absolute()
                .left(relative(base_left))
                .top(px(body_h / 2.0 - node_h / 2.0))
                .w(px(base_w))
                .h(px(node_h))
                .flex()
                .flex_col()
                .justify_center()
                .px(px(10.))
                .rounded(px(8.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(SharedString::from(format!(
                            "⎇ {}",
                            i18n::t!("fleet.graph_main")
                        ))),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("fleet.graph_card_base"))),
                ),
        );

        // HEAD node (right, only when something is finished, the merge destination).
        if any_done {
            body = body.child(
                div()
                    .absolute()
                    .left(relative(head_left))
                    .top(px(body_h / 2.0 - node_h / 2.0))
                    .w(px(head_w))
                    .h(px(node_h))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .px(px(10.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from("HEAD")),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("fleet.graph_card_head"))),
                    ),
            );
        }

        // Agent cards (left bar = attribution color, badge + name + state dot, sub + tokens).
        for (index, lane) in lanes.iter().enumerate() {
            let color = lane.color;
            let tokens = SharedString::from(format!(
                "{}/{}",
                agent_panel::human_tokens(lane.tokens_used),
                agent_panel::human_tokens(lane.tokens_max)
            ));
            let sub = match &lane.branch {
                Some(name) => {
                    SharedString::from(format!("⎇ {}  ·  {}", name, activity_label(lane.activity)))
                }
                None => activity_label(lane.activity),
            };
            let space = lane.space_index;
            let thread = lane.thread_index;
            body = body.child(
                div()
                    .id(("graph-card", index))
                    .absolute()
                    .left(relative(card_left))
                    .top(px(tops[index]))
                    .w(px(card_w))
                    .h(px(card_h))
                    .flex()
                    .overflow_hidden()
                    .rounded(px(9.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|style| style.border_color(color))
                    .child(div().w(px(3.)).h_full().flex_none().bg(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap(px(3.))
                            .px(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .child(agent_panel::agent_badge(lane.agent.as_ref(), 15.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg0)
                                            .child(lane.name.clone()),
                                    )
                                    .child(agent_panel::activity_dot(
                                        ("graph-card-dot", index),
                                        10.0,
                                        color,
                                        lane.activity,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(10.))
                                            .text_color(theme.fg2)
                                            .child(sub),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(10.))
                                            .text_color(theme.fg2)
                                            .child(tokens),
                                    ),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.focus_fleet_agent(space, thread, window, cx)
                        }),
                    ),
            );
        }

        body.into_any_element()
    }

    // ── N-way split grid (mock `.acell`, M14 #3) ──

    /// The grid itself. **+ adds an Agent/Terminal, × closes one** (up to 8). To fill the whole screen,
    /// each cell uses flex in rows × columns with `flex_1` (equal growth in width and height). Column count is automatic.
    fn render_fleet_grid(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut stage = div()
            .id("fleet-stage")
            .flex_1()
            .min_h_0()
            .flex()
            .gap(px(8.))
            .p(px(10.));
        for (index, pane) in self.stage_cards() {
            stage = stage.child(self.render_fleet_cell(index, pane, cx));
        }
        stage.into_any_element()
    }

    /// A TaskSpace surface. Tasks embed the same `Entity<AgentPanel>` as the normal view, so
    /// markdown / tool calls / permissions / composer / thread tabs / ACP streaming all use the same implementation.
    fn render_fleet_cell(
        &self,
        index: usize,
        pane: FleetPane,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let space = pane_space(&pane);
        let session_index = self.session_index_for_space(space);
        let color = session_index
            .map(|session| self.project_sessions.projects[session].color)
            .unwrap_or(theme.fg2);
        let header = self.render_task_header(index, space, cx);
        let mut cell = div()
            .id(("fleet-cell", index))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg0)
            // Top line = TaskSpace attribution color. The agent thread's color is drawn by the embedded panel itself.
            .child(div().h(px(2.)).flex_none().bg(color))
            .child(header);
        // Transition snapshot band (P1): a Task cell shows "what now / how it ended" plus a plan meter on one line.
        // The representative is the thread with the most important activity (same rule as lane rollup). Without a digest, hide the band.
        if let Some(panel) = self.fleet_cell_agent(index) {
            let snapshot = {
                let statuses = panel.read(cx).statuses();
                statuses
                    .into_iter()
                    .max_by_key(|status| status.activity.urgency())
                    .and_then(|status| {
                        status
                            .digest
                            .clone()
                            .map(|digest| (digest, status.plan_done, status.plan_total))
                    })
            };
            if let Some((digest, plan_done, plan_total)) = snapshot {
                cell = cell.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(9.))
                        .py(px(3.))
                        .border_b_1()
                        .border_color(theme.border)
                        .when(plan_total > 0, |element| {
                            element.child(
                                div()
                                    .flex_none()
                                    .text_size(px(9.))
                                    .text_color(theme.fg2)
                                    .child(plan_meter(plan_done, plan_total)),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(10.))
                                .text_color(theme.fg1)
                                .child(digest),
                        ),
                );
            }
        }
        if let Some(session_index) = session_index {
            let agent = self.fleet_cell_agent(index);
            let agent_surface = agent.is_some();
            cell = cell.capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                this.switch_project(session_index, window, cx);
                if let Some(panel) = &agent {
                    this.project_sessions.projects[session_index]
                        .session
                        .agent_panel = panel.clone();
                }
                // After clicking a Fleet cell, the selection settles on exactly one of Agents or a file tab.
                this.select_surface(if agent_surface {
                    SurfaceSelection::Agent
                } else {
                    SurfaceSelection::Editor
                });
            }));
        }
        let body = session_index
            .map(|session_index| {
                let appointing = self.chrome.captain_appointing
                    && self.is_bridge(session_index)
                    && settings::get(cx).captain_agent.is_none();
                let transcript = if appointing {
                    self.render_captain_appoint(cx)
                } else {
                    self.conversation_panel(session_index)
                        .cached(StyleRefinement::default().flex().flex_col().size_full())
                        .into_any_element()
                };
                // The thread tab row is at the top of the conversation column (the row that selects the conversation partner). The side pane has its own heading,
                // and opening/closing is toggled from the Task heading (FLEET §3.5).
                let conversation = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.render_thread_tabs(session_index, cx))
                    .child(div().flex_1().min_h_0().child(transcript))
                    .into_any_element();
                let side = self
                    .stage_side(space)
                    .map(|side| self.render_side_pane(session_index, side, cx));
                self.render_card_body(("task-side-resize", session_index), conversation, side, cx)
            })
            .unwrap_or_else(|| {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.fg2)
                    .child(i18n::t!("fleet.space_closed"))
                    .into_any_element()
            });
        cell = cell.child(div().flex_1().min_h_0().overflow_hidden().child(body));
        cell.into_any_element()
    }

    // ── Bottom dock (news / terminal, 2026-07-27) ──

    /// The bottom of the fleet. Drag its top edge to resize; tabs switch between news ⇄ terminal.
    /// The terminal is **the real shell of the active Task** (cwd = its worktree), the same entity as the cell's Terminal surface.
    fn render_fleet_bottom(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let view = self.chrome.fleet_bottom_view;
        let tab =
            |id: &'static str, label: SharedString, target: FleetBottomView, theme: &Theme| {
                let active = view == target;
                div()
                    .id(id)
                    .px(px(9.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .text_size(px(9.5))
                    .font_weight(if active {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { theme.fg0 } else { theme.fg2 })
                    .when(active, |element| element.bg(theme.bg2))
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0))
                    .child(label)
            };
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .pt(px(5.))
            .pb(px(3.))
            .child(
                tab(
                    "fleet-bottom-news",
                    SharedString::from(i18n::t!("fleet.news")),
                    FleetBottomView::News,
                    &theme,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.set_fleet_bottom_view(FleetBottomView::News, cx)
                    }),
                ),
            )
            .child(
                tab(
                    "fleet-bottom-terminal",
                    SharedString::from(i18n::t!("fleet.cell_terminal")),
                    FleetBottomView::Terminal,
                    &theme,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.set_fleet_bottom_view(FleetBottomView::Terminal, cx)
                    }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(9.))
                    .text_color(theme.fg2.alpha(0.7))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(match view {
                        FleetBottomView::News => SharedString::from(i18n::t!("fleet.news_hint")),
                        FleetBottomView::Terminal => self
                            .active_slot()
                            .map(|slot| {
                                SharedString::from(i18n::t!(
                                    "fleet.terminal_hint",
                                    "name" => slot.task_space.title.clone()
                                ))
                            })
                            .unwrap_or_default(),
                    }),
            )
            .child(
                div()
                    .id("fleet-bottom-hide")
                    .flex_none()
                    .px(px(6.))
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0))
                    .child("▾")
                    .tooltip(Tooltip::text(
                        i18n::t!("fleet.bottom_collapse"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.toggle_fleet_bottom_collapsed(cx)),
                    ),
            );
        // When collapsed (height below the minimum), keep only the heading band = always restoreable.
        let collapsed = self.chrome.bottom_height <= BOTTOM_DOCK_MIN;
        let body = if collapsed {
            div().flex_none().into_any_element()
        } else {
            match view {
                FleetBottomView::News => self.render_newsfeed(cx),
                FleetBottomView::Terminal => {
                    self.project_sessions
                        .session(self.project_sessions.active)
                        .map(|session| {
                            div()
                                .flex_1()
                                .min_h_0()
                                .overflow_hidden()
                                .child(session.terminal_dock.clone().cached(
                                    StyleRefinement::default().flex().flex_col().size_full(),
                                ))
                                .into_any_element()
                        })
                        .unwrap_or_else(|| div().flex_1().into_any_element())
                }
            }
        };
        div()
            .flex_none()
            .h(px(if collapsed {
                26.
            } else {
                self.chrome.bottom_height
            }))
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.bg0)
            .child(self.render_bottom_resize_handle(cx))
            .child(head)
            .child(body)
            .into_any_element()
    }

    /// Switch the bottom tabs. Selecting the terminal side **acquires the real process** immediately (no empty tab shown).
    pub(crate) fn set_fleet_bottom_view(&mut self, view: FleetBottomView, cx: &mut Context<Self>) {
        self.chrome.fleet_bottom_view = view;
        if self.chrome.bottom_height <= BOTTOM_DOCK_MIN {
            self.chrome.bottom_height = BOTTOM_DOCK_HEIGHT; // clicking a tab while collapsed opens it
        }
        if view == FleetBottomView::Terminal {
            if let Some(session) = self.project_sessions.session(self.project_sessions.active) {
                session
                    .terminal_dock
                    .clone()
                    .update(cx, |dock, cx| dock.ensure_active(cx));
            }
        }
        cx.notify();
    }

    fn toggle_fleet_bottom_collapsed(&mut self, cx: &mut Context<Self>) {
        self.chrome.bottom_height = if self.chrome.bottom_height <= BOTTOM_DOCK_MIN {
            BOTTOM_DOCK_HEIGHT
        } else {
            BOTTOM_DOCK_MIN
        };
        cx.notify();
    }

    // ── News feed (mock bottom) ──

    /// Clicked a news row: go to its Task (or the Captain if it is Captain's orchestration, O13). Do nothing if the Task is gone.
    pub(crate) fn open_news_item(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.notifications.news.get(index) else {
            return;
        };
        match item.space.clone() {
            Some(space) => {
                if let Some(session_index) = self.session_index_for_space(&space) {
                    self.chrome.captain_appointing = false;
                    self.switch_project(session_index, window, cx);
                }
            }
            None if item.kind == NewsKind::Captain => {
                self.focus_captain(&FocusCaptain, window, cx);
            }
            None => {}
        }
    }

    /// Permanent news (control P2, format of mock `fleet-dashboard.html` bottom). Source is a mirror of task_events
    /// (`NotificationCenter.news`, backfilled at startup and appended live on transitions). A row = time + attribution chip
    /// (thread/Task color, Captain is round) + **bold name** + event text. Newest first.
    fn render_newsfeed(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let mut list = div()
            .id("fleet-news")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(4.));
        if self.notifications.news.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(4.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(i18n::t!("fleet.news_idle")),
            );
        }
        for (index, item) in self.notifications.news.iter().take(30).enumerate() {
            let chip = div()
                .flex_none()
                .size(px(7.))
                .bg(item.color)
                // Attribution = color, kind = shape: agents/Tasks are rounded rectangles, Captain is a circle.
                .map(|chip| {
                    if item.kind == NewsKind::Captain {
                        chip.rounded_full()
                    } else {
                        chip.rounded(px(2.))
                    }
                });
            let clickable = item.space.is_some() || item.kind == NewsKind::Captain;
            list = list.child(
                div()
                    .id(("news-row", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(2.))
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    // Click to go to that Task (or the Captain for Captain's orchestration, O13).
                    .when(clickable, |row| {
                        row.cursor_pointer()
                            .hover(|style| style.bg(theme.bg2))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.open_news_item(index, window, cx)
                                }),
                            )
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(52.))
                            .text_size(px(9.5))
                            .text_color(theme.fg2)
                            .child(agent_panel::relative_time_label(item.at_ms)),
                    )
                    .child(chip)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .flex()
                            .items_baseline()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_1() // min_w_0 goes with flex_1 (alone it collapses to width 0 and disappears)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(item.text.clone()),
                            ),
                    ),
            );
        }
        // The height is owned by the bottom dock (`render_fleet_bottom`); here we only fill the container as its content.
        list.into_any_element()
    }
}

/// Request sent to an agent by "Fix conflicts" (O19). List the conflicting files and ask it to take in the integration target,
/// resolve while preserving both intents, and commit (integration is pressed by a human; we do not integrate here).
pub(crate) fn conflict_prompt(base: &str, paths: &[String]) -> String {
    let files: String = paths.iter().map(|path| format!("- {path}\n")).collect();
    i18n::t!("fleet.conflict_prompt", "base" => base, "files" => files.trim_end())
}

/// Number of files to list in the toast for an integration refused due to local changes. Show only the count for the rest and open all on click.
const BLOCKED_PATHS_IN_TOAST: usize = 5;
/// Number of files to list in one line with the same reason (action-needed card, news, ledger event).
const BLOCKED_PATHS_IN_SUMMARY: usize = 3;

/// First `shown` paths from `paths` and, if there are more, "N more files".
fn blocked_paths_head(paths: &[String], shown: usize) -> Vec<String> {
    let mut head: Vec<String> = paths.iter().take(shown).cloned().collect();
    let rest = paths.len().saturating_sub(shown);
    if rest > 0 {
        head.push(i18n::t!("fleet.integrate_more_files", "count" => rest));
    }
    head
}

/// Notice for an integration refused due to local changes in the integration target (2026-10-03): heading (the reason and how to integrate) plus
/// one file per line. If they do not all fit, a click opens the full list.
fn blocked_integration_toast(
    blocking: &project::BlockingLocalChanges,
) -> (String, Option<(SharedString, String)>) {
    let headline = match blocking.reason {
        project::BlockingReason::Staged => i18n::t!("fleet.toast_integrate_staged"),
        project::BlockingReason::Overlapping => i18n::t!("fleet.toast_integrate_overlap"),
    };
    let lines = blocked_paths_head(&blocking.paths, BLOCKED_PATHS_IN_TOAST);
    let details = (blocking.paths.len() > BLOCKED_PATHS_IN_TOAST).then(|| {
        (
            SharedString::from(i18n::t!("fleet.integrate_blocked_title")),
            blocking.paths.join("\n"),
        )
    });
    (format!("{headline}\n{}", lines.join("\n")), details)
}

/// One-line reason an integration was refused due to local changes in the integration target (action-needed card, news, ledger event, 2026-10-03).
fn blocked_integration_summary(blocking: &project::BlockingLocalChanges) -> String {
    let paths = blocked_paths_head(&blocking.paths, BLOCKED_PATHS_IN_SUMMARY).join(", ");
    match blocking.reason {
        project::BlockingReason::Staged => {
            i18n::t!("fleet.integrate_staged_summary", "paths" => paths)
        }
        project::BlockingReason::Overlapping => {
            i18n::t!("fleet.integrate_overlap_summary", "paths" => paths)
        }
    }
}

/// Maximum number of Tasks to create at once in a fan-out (O23).
pub(crate) const MAX_FANOUT: usize = 6;

/// One Task to create from a single request (O23).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FanoutTask {
    /// Text used as the source of the branch name (`task/<slug>`).
    pub(crate) slug_source: String,
    /// Explicit branch name (with a suffix added in the details "Branch" field; empty = derived from the slug).
    pub(crate) branch: Option<String>,
    /// Agent to talk to (display name; `None` = default agent).
    pub(crate) agent: Option<String>,
    /// Marker added to the Task name ("Codex", "Claude Code #2"). Omitted when there is only one Task.
    pub(crate) title_suffix: Option<String>,
}

/// Determine the Tasks to create from the request, the explicit branch name, the chosen agent, and the per-agent counts
/// (pure function). With no agent selected, create one with the default agent (as before). With only one Task,
/// do not add a name marker. Counts are capped by [`MAX_FANOUT`].
pub(crate) fn plan_fanout(
    prompt: &str,
    branch: Option<&str>,
    agents: &[String],
    per_agent: usize,
) -> Vec<FanoutTask> {
    let per_agent = per_agent.max(1);
    if agents.is_empty() || (agents.len() == 1 && per_agent == 1) {
        return vec![FanoutTask {
            slug_source: prompt.to_string(),
            branch: branch.map(str::to_string),
            agent: agents.first().cloned(),
            title_suffix: None,
        }];
    }
    let first_line = prompt.lines().next().unwrap_or("");
    let mut plan = Vec::new();
    for agent in agents {
        for number in 1..=per_agent {
            let id = if per_agent > 1 {
                format!("{}-{number}", project::task_slug(agent))
            } else {
                project::task_slug(agent)
            };
            plan.push(FanoutTask {
                slug_source: format!("{first_line} {id}"),
                branch: branch.map(|branch| format!("{branch}-{id}")),
                agent: Some(agent.clone()),
                title_suffix: Some(if per_agent > 1 {
                    format!("{agent} #{number}")
                } else {
                    agent.clone()
                }),
            });
        }
    }
    plan.truncate(MAX_FANOUT);
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_request_is_one_task_with_the_default_agent() {
        let plan = plan_fanout("fix login\nmore detail", Some("feature/login"), &[], 1);
        assert_eq!(
            plan,
            vec![FanoutTask {
                slug_source: "fix login\nmore detail".into(),
                branch: Some("feature/login".into()),
                agent: None,
                title_suffix: None,
            }]
        );
        let one = plan_fanout("fix login", None, &["Codex".to_string()], 1);
        assert_eq!(one.len(), 1);
        assert_eq!(
            one[0].agent.as_deref(),
            Some("Codex"),
            "one Task for the one selected agent"
        );
        assert_eq!(
            one[0].title_suffix, None,
            "no name marker for a single Task"
        );
    }

    #[test]
    fn fanout_names_each_task_after_its_agent() {
        let agents = vec!["Claude Code".to_string(), "Codex".to_string()];
        let plan = plan_fanout("fix login\ndetail", Some("login"), &agents, 1);
        assert_eq!(
            plan.iter()
                .map(|task| (
                    task.slug_source.as_str(),
                    task.branch.as_deref(),
                    task.agent.as_deref(),
                    task.title_suffix.as_deref()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "fix login claude-code",
                    Some("login-claude-code"),
                    Some("Claude Code"),
                    Some("Claude Code")
                ),
                (
                    "fix login codex",
                    Some("login-codex"),
                    Some("Codex"),
                    Some("Codex")
                ),
            ]
        );
        let twice = plan_fanout("x", None, &agents, 2);
        assert_eq!(
            twice
                .iter()
                .filter_map(|task| task.title_suffix.as_deref())
                .collect::<Vec<_>>(),
            vec!["Claude Code #1", "Claude Code #2", "Codex #1", "Codex #2"]
        );
        let many: Vec<String> = acp_client::AGENT_LABELS
            .iter()
            .map(|label| label.to_string())
            .collect();
        assert_eq!(plan_fanout("x", None, &many, 3).len(), MAX_FANOUT, "capped");
    }

    /// O13: a news row can jump to its Task (we remember the Task when adding it as a ledger mirror).
    #[gpui::test]
    fn a_news_line_jumps_to_its_task(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!("mycoder_news_jump_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let first = base.join("main");
        let second = base.join("task");
        std::fs::create_dir_all(&first).expect("I can make it");
        std::fs::create_dir_all(&second).expect("I can make it");
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(vec![first.clone(), second.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.project_sessions.projects[1].task_space.kind = SpaceKind::Task;
            workspace.transition_task_space(1, TaskPhase::ReviewReady, "test", Some("Fixed"), cx);
            let space = workspace.project_sessions.projects[1].task_space.id.clone();
            assert_eq!(workspace.notifications.news[0].space.as_ref(), Some(&space));

            workspace.switch_project(0, window, cx);
            assert_eq!(workspace.project_sessions.active, 0);
            workspace.open_news_item(0, window, cx);
            assert_eq!(workspace.project_sessions.active, 1, "go to the news Task");
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// O19: the "fix conflicts" request lists conflicting files and asks to take in the integration target (does not integrate).
    #[test]
    fn the_conflict_prompt_lists_the_files_and_the_base() {
        let prompt = conflict_prompt("main", &["a.txt".to_string(), "src/lib.rs".to_string()]);
        assert!(prompt.contains("- a.txt\n- src/lib.rs"), "{prompt}");
        assert!(prompt.contains("git merge main"), "{prompt}");
    }

    /// O19: when a pre-merge check finds conflicts, remember the conflicting files and change "Next" to "Fix conflicts"
    /// (nothing is sent to the agent; we only remember here). Do not touch the integration target.
    #[gpui::test]
    fn a_conflicting_integration_offers_to_have_the_agent_fix_it(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!("mycoder_conflict_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(base.join("repo")).expect("Create a working folder");
        let base = paths::canonicalize(&base).expect("Can be normalized");
        let repo = base.join("repo");
        let task = base.join("repo-worktrees").join("conflict");
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()
                .expect("can start git")
        };
        if !git(&repo, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        std::fs::write(repo.join("a.txt"), "base\n").expect("I can write");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "base"]);
        let added = git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "task/conflict",
                task.to_str().expect("path"),
            ],
        );
        assert!(added.status.success(), "{added:?}");
        std::fs::write(task.join("a.txt"), "task\n").expect("I can write");
        git(&task, &["commit", "-qam", "task"]);
        std::fs::write(repo.join("a.txt"), "main\n").expect("I can write");
        git(&repo, &["commit", "-qam", "main"]);
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(vec![repo.clone(), task.clone()], Theme::dark(), None, cx)
        });
        let space = workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let index = workspace
                .project_sessions
                .projects
                .iter()
                .position(|slot| slot.worktree.root() == task.as_path())
                .expect("Task is on the rail");
            let slot = &mut workspace.project_sessions.projects[index];
            assert!(
                !slot.task_space.is_integration(),
                "task/ of worktree teeth Task"
            );
            slot.task_space.phase = TaskPhase::MergeReady;
            let space = slot.task_space.id.clone();
            workspace.integrate_task(space.clone(), cx);
            space
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert_eq!(
                workspace.task_conflicts(&space),
                Some(["a.txt".to_string()].as_slice()),
                "remember conflicting files"
            );
            let index = workspace.session_index_for_space(&space).expect("Task");
            assert_eq!(
                workspace.project_sessions.projects[index].task_space.phase,
                TaskPhase::MergeReady,
                "returns without integrating"
            );
        });
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).expect("Can read"),
            "main\n",
            "integration target is untouched"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// 2026-10-03: even if the integration target has local changes (like the user's main: a CLAUDE.md edit + an untracked folder),
    /// merge Tasks that do not overlap. Refuse Tasks that touch CLAUDE.md and name the files in the toast and action-needed card
    /// (this is not a conflict, so do not use "Fix conflicts"). Local changes remain untouched in both cases.
    #[gpui::test]
    fn integration_goes_through_unless_it_touches_local_changes(cx: &mut gpui::TestAppContext) {
        let base =
            std::env::temp_dir().join(format!("mycoder_local_changes_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(base.join("repo")).expect("Create a working folder");
        let base = paths::canonicalize(&base).expect("Can be normalized");
        let repo = base.join("repo");
        let clean = base.join("repo-worktrees").join("clean");
        let overlap = base.join("repo-worktrees").join("overlap");
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()
                .expect("can start git")
        };
        if !git(&repo, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        // The merge commit for integration is made with mycoder's git (without `-c`), so write the author and line-ending settings
        // in the repository config (on Windows runners without a git author, merge fails without this).
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        std::fs::write(repo.join("CLAUDE.md"), "# guide\n").expect("I can write");
        std::fs::write(repo.join("a.txt"), "base\n").expect("I can write");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "base"]);
        for (branch, worktree, file) in [
            ("task/clean", &clean, "a.txt"),
            ("task/overlap", &overlap, "CLAUDE.md"),
        ] {
            let added = git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    branch,
                    worktree.to_str().expect("path"),
                ],
            );
            assert!(added.status.success(), "{added:?}");
            std::fs::write(worktree.join(file), "task\n").expect("I can write");
            git(worktree, &["commit", "-qam", "task"]);
        }
        let edited = "# guide\nlocal only\n";
        std::fs::write(repo.join("CLAUDE.md"), edited).expect("I can write");
        std::fs::create_dir_all(repo.join("reports")).expect("I can make it");
        std::fs::write(repo.join("reports/r.md"), "report\n").expect("I can write");
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(
                vec![repo.clone(), clean.clone(), overlap.clone()],
                Theme::dark(),
                None,
                cx,
            )
        });
        let integrate = |root: &Path, cx: &mut gpui::VisualTestContext| {
            workspace.update_in(cx, |workspace, _window, cx| {
                for session in workspace.project_sessions.sessions_mut() {
                    session._watch = None;
                    session._watch_pump = None;
                }
                let index = workspace
                    .project_sessions
                    .projects
                    .iter()
                    .position(|slot| slot.worktree.root() == root)
                    .expect("Task is on the rail");
                let slot = &mut workspace.project_sessions.projects[index];
                slot.task_space.phase = TaskPhase::MergeReady;
                let space = slot.task_space.id.clone();
                workspace.integrate_task(space.clone(), cx);
                space
            })
        };

        let space = integrate(&clean, cx);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let index = workspace.session_index_for_space(&space).expect("Task");
            assert_eq!(
                workspace.project_sessions.projects[index].task_space.phase,
                TaskPhase::Integrated,
                "merges when local changes do not overlap"
            );
        });
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).expect("Can read"),
            "task\n"
        );

        let space = integrate(&overlap, cx);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let index = workspace.session_index_for_space(&space).expect("Task");
            let task_space = &workspace.project_sessions.projects[index].task_space;
            assert_eq!(
                task_space.phase,
                TaskPhase::MergeReady,
                "returns without integrating"
            );
            assert_eq!(
                task_space.result_summary, None,
                "do not overwrite the Task summary"
            );
            let blocking = project::BlockingLocalChanges {
                reason: project::BlockingReason::Overlapping,
                paths: vec!["CLAUDE.md".to_string()],
            };
            let reasons: Vec<Option<String>> = workspace
                .control_attention_queue(cx)
                .into_iter()
                .filter_map(|item| match item.kind {
                    crate::workspace::control_view::AttentionKind::Review {
                        phase: TaskPhase::MergeReady,
                        blocked,
                        ..
                    } => Some(blocked.map(|blocked| blocked.to_string())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                reasons,
                vec![Some(blocked_integration_summary(&blocking))],
                "add the reason naming files to the action-needed card"
            );
            assert_eq!(workspace.task_conflicts(&space), None, "not a conflict");
            let toast = workspace.notifications.toasts.last().expect("notice");
            assert_eq!(
                toast.text.to_string(),
                format!("{}\nCLAUDE.md", i18n::t!("fleet.toast_integrate_overlap"))
            );
            assert!(
                toast.action.is_none(),
                "does not keep the full text when it fits"
            );
        });
        assert_eq!(
            std::fs::read_to_string(repo.join("CLAUDE.md")).expect("Can read"),
            edited,
            "local changes remain untouched"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("reports/r.md")).expect("Can read"),
            "report\n"
        );

        // If the local changes are backed out (here, reverted), Integrate can be pressed again. The refusal reason is cleared.
        std::fs::write(repo.join("CLAUDE.md"), "# guide\n").expect("I can write");
        let space = integrate(&overlap, cx);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let index = workspace.session_index_for_space(&space).expect("Task");
            assert_eq!(
                workspace.project_sessions.projects[index].task_space.phase,
                TaskPhase::Integrated
            );
            assert!(workspace.chrome.task_integration_blocked.is_empty());
        });
        assert_eq!(
            std::fs::read_to_string(repo.join("CLAUDE.md")).expect("Can read"),
            "task\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("reports/r.md")).expect("Can read"),
            "report\n",
            "untracked folder remains untouched to the end"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// 2026-10-03: a notice for an integration refused due to local changes lists up to 5 files, shows only a count for the rest, and opens all on click.
    /// The action-needed summary lists up to 3 files.
    #[test]
    fn blocked_integration_names_a_few_files_and_keeps_the_rest_behind_details() {
        let blocking = project::BlockingLocalChanges {
            reason: project::BlockingReason::Staged,
            paths: (1..=7).map(|number| format!("f{number}.txt")).collect(),
        };
        let (text, details) = blocked_integration_toast(&blocking);
        let more = i18n::t!("fleet.integrate_more_files", "count" => 2);
        assert_eq!(
            text,
            format!(
                "{}\nf1.txt\nf2.txt\nf3.txt\nf4.txt\nf5.txt\n{more}",
                i18n::t!("fleet.toast_integrate_staged")
            )
        );
        let (_, full) = details.expect("full text when it does not fit");
        assert_eq!(full.lines().count(), 7);
        assert_eq!(
            blocked_integration_summary(&blocking),
            i18n::t!(
                "fleet.integrate_staged_summary",
                "paths" => format!("f1.txt, f2.txt, f3.txt, {}", i18n::t!("fleet.integrate_more_files", "count" => 4))
            )
        );
    }

    /// O23: create two Tasks from one request and place them on the stage (an empty request starts no agent).
    #[gpui::test]
    fn fanout_creates_one_task_per_agent_and_puts_them_on_the_stage(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!("mycoder_fanout_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).expect("Create a working folder");
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&repo)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
                .expect("can start git")
        };
        if !git(&["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        std::fs::write(repo.join("a.txt"), "1\n").expect("I can write");
        git(&["add", "-A"]);
        git(&["commit", "-qm", "first"]);
        let repo = paths::canonicalize(&repo).expect("Can be normalized");
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.chrome.fleet_mode = true;
            let plan = plan_fanout(
                "",
                None,
                &["Claude Code".to_string(), "Codex".to_string()],
                1,
            );
            workspace.create_prompted_tasks(String::new(), project::TaskStart::default(), plan, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let roots: Vec<PathBuf> = workspace
                .project_sessions
                .projects
                .iter()
                .map(|slot| slot.worktree.root().to_path_buf())
                .collect();
            let worktrees = base.join("repo-worktrees");
            let worktrees = paths::canonicalize(&worktrees).unwrap_or(worktrees);
            assert!(
                roots.contains(&worktrees.join("claude-code"))
                    && roots.contains(&worktrees.join("codex")),
                "worktrees per agent: {roots:?}"
            );
            assert_eq!(
                workspace.chrome.stage_pinned.len(),
                2,
                "placed on the stage"
            );
            assert_eq!(workspace.chrome.stage_columns, 2);
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// O20: a Task whose setup failed holds back its request; "Skip and start" sends it and clears the hold.
    #[gpui::test]
    fn a_task_whose_setup_failed_keeps_its_prompt_until_started(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_setup_pending_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).expect("Create a working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.project_sessions.projects[0].task_space.kind = SpaceKind::Task;
            workspace.project_sessions.projects[0].task_space.phase = TaskPhase::Failed;
            assert!(!workspace.task_waits_for_setup(0));
            let space = workspace.project_sessions.projects[0].task_space.id.clone();
            // To avoid starting a real agent, leave the request empty (the send path is not exercised here).
            workspace
                .chrome
                .pending_task_prompts
                .insert(space, String::new());
            assert!(
                workspace.task_waits_for_setup(0),
                "failure card shows Retry / Skip"
            );

            workspace.start_task_without_setup(0, cx);
            assert!(!workspace.task_waits_for_setup(0), "hold is cleared");
            assert_eq!(
                workspace.project_sessions.projects[0].task_space.phase,
                TaskPhase::Planned
            );
        });
        std::fs::remove_dir_all(&root).ok();
    }
}
