//! In-progress rows for ＋ Task creation (O20, A03) — show a row in the Fleet sidebar while the
//! worktree is being created and the setup script is running, with cancel and retry actions.
//!
//! Previously nothing appeared after pressing "Create" until the worktree and setup script finished;
//! with a large repository or a setup that runs `pnpm install`, you could not even tell whether the
//! button press registered. Creation now runs one at a time in the background (fan-out is also
//! sequential, because parallel `git worktree add` calls in the same repository collide on the ref
//! lock), and the row is rewritten as each stage advances.
//!
//! **Cancelling means "discard the result"**: the Host has no way to stop a running git or setup
//! script mid-flight (and we want the same behavior over SSH). Queued items are removed without
//! being created; items already being created have their worktree and freshly cut branch deleted
//! once the current stage finishes. Until then, show "cancelling...".

use super::fleet_view::FanoutTask;
use crate::workspace::*;

/// One task being created (one sidebar row).
#[derive(Debug, Clone)]
pub(crate) struct TaskCreation {
    pub(crate) id: u64,
    /// Which repository's fleet to show it in (`repository_key`; the sidebar shows only the one
    /// selected repository).
    pub(crate) repository_key: String,
    /// First line of the row (first line of the request, with a fan-out mark).
    pub(crate) title: SharedString,
    pub(crate) stage: CreationStage,
    /// Cancel was pressed (discard the result when the current stage finishes).
    pub(crate) cancelled: bool,
    /// Keep the original input verbatim for retrying.
    pub(crate) prompt: String,
    pub(crate) start: project::TaskStart,
    pub(crate) task: FanoutTask,
    /// If the base was another task's branch, that task (O21, A07, parent/child). Recorded in the
    /// child's ledger entry if creation succeeds.
    pub(crate) parent: Option<SpaceId>,
    /// For a Captain proposal row, its execution record (a copy of the DB's `captain_proposal_rows`,
    /// R09). The record is written at each stage before advancing, and on exit it comes back as an
    /// "interrupted row". `None` for ＋ Task and fan-out.
    pub(crate) proposal_row: Option<storage::ProposalRowRecord>,
}

/// Which stage a task creation is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CreationStage {
    /// Waiting in line behind a fan-out.
    Waiting,
    /// Fast-forwarding the integration target to upstream (once per request).
    Syncing,
    /// `git worktree add` and copying in `.worktreeinclude`.
    Worktree,
    /// Running the setup script (`.mycoder/worktree-setup.sh`).
    Setup,
    /// Creation failed (first line of the reason). Retry / close.
    Failed(SharedString),
    /// A Captain proposal row left mid-creation by a previous launch (R09). The exact step is in
    /// the `proposal_row` record. Never resumed automatically (launching the app does not start an
    /// agent). Resume / stop.
    Interrupted,
}

/// Reservation to rename an automatically named branch (O23, A23). If the request's first line
/// has no alphanumeric characters, the branch becomes `task/task`, `task/task-2`, etc., and you
/// cannot tell which task is which. When the first thread gets a name, rename the branch to
/// `task/<slug>` from that name ([`Workspace::rename_auto_branch`]). The reservation lasts only for
/// this launch (no rename after a restart).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AutoBranch {
    /// Name at creation time. When renaming, check we're still on that name (don't touch it if a
    /// human changed it).
    pub(crate) branch: String,
    /// Fan-out mark (the agent's slug). Kept after the renamed name so side-by-side tasks can be
    /// told apart.
    pub(crate) suffix: Option<String>,
}

/// Whether to reserve a rename: only when no name was explicitly given and no slug could be made
/// from the request's first line (it fell back to the default `task`). A name derived from an
/// English request (`task/fix-the-parser`) is kept as-is.
pub(crate) fn auto_branch_plan(task: &FanoutTask, branch: &str) -> Option<AutoBranch> {
    if task.branch.is_some() {
        return None;
    }
    // The fan-out slug source is "first line + space + agent slug" (`plan_fanout`).
    let (source, suffix) = match (&task.title_suffix, task.slug_source.rsplit_once(' ')) {
        (Some(_), Some((source, id))) => (source, Some(id.to_string())),
        _ => (task.slug_source.as_str(), None),
    };
    (project::task_slug(source) == "task").then(|| AutoBranch {
        branch: branch.to_string(),
        suffix,
    })
}

/// Result of creating one worktree (passed from background to foreground).
pub(super) struct CreatedWorktree {
    pub(super) target: PathBuf,
    pub(super) branch: String,
    /// Whether this branch was just created (safe to delete on cancel). False for a worktree of a
    /// branch that already existed.
    pub(super) new_branch: bool,
    /// Failure copying in `.worktreeinclude` (treated like a setup failure and reported to the user).
    pub(super) include_failure: Option<String>,
    /// Whether to run the setup script (it exists and wasn't skipped this time).
    pub(super) run_setup: bool,
}

/// Create a worktree and copy in `.worktreeinclude` (the setup script is not run yet). Call from a
/// background thread.
fn create_worktree_for(
    host: &dyn host::Host,
    root: &Path,
    start: &project::TaskStart,
    task: &FanoutTask,
) -> anyhow::Result<CreatedWorktree> {
    let known = project::git_branches_on(host, root);
    let without_setup = project::TaskStart {
        branch: task.branch.clone(),
        base: start.base.clone(),
        skip_setup: true,
    };
    let (target, branch, include_failure) =
        project::create_task_with_on(host, root, &task.slug_source, &without_setup)?;
    let run_setup =
        !start.skip_setup && host.metadata(&project::worktree_setup_script(root)).is_ok();
    Ok(CreatedWorktree {
        new_branch: !known.contains(&branch),
        target,
        branch,
        include_failure,
        run_setup,
    })
}

/// Delete a cancelled task's worktree and the branch just cut for it. Call from a background thread.
fn discard_worktree(
    host: &dyn host::Host,
    root: &Path,
    created: &CreatedWorktree,
) -> anyhow::Result<()> {
    // Copied files and setup output are untracked, so git refuses without force.
    project::remove_worktree_on(host, root, &created.target, true)?;
    if created.new_branch {
        // A branch cut from the base and used only within this creation.
        project::delete_branch_on(host, root, &created.branch, true)?;
    }
    Ok(())
}

/// Creation turns (per repository, shared across all windows in this launch). ＋ Task, fan-out, and
/// Captain proposal rows (approval or separately pressed "Resume") each run one turn at a time:
/// this avoids parallel `git worktree add` in the same repository (ref lock collisions) and stops
/// two turns from both seeing a branch name as free and fighting over one worktree (the name is
/// chosen from what is free immediately before creation, R09).
#[derive(Default)]
struct CreationTurns(HashMap<String, Arc<futures::lock::Mutex<()>>>);

impl gpui::Global for CreationTurns {}

/// A repository's turn (lock at the start of the turn and hold until it finishes).
pub(super) fn creation_turn(repository_key: &str, cx: &mut App) -> Arc<futures::lock::Mutex<()>> {
    cx.default_global::<CreationTurns>()
        .0
        .entry(repository_key.to_string())
        .or_default()
        .clone()
}

/// Combine a copy failure and a setup failure into one reason (shown on the task card).
fn join_failures(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}\n{second}")),
        (first, second) => first.or(second),
    }
}

impl Workspace {
    /// Cut tasks from the integration target of the selected repository (＋ Task, fan-out, O20/O23).
    /// The integration target is chosen the same way as in the sidebar and for Captain (the main
    /// worktree, O21).
    pub(super) fn create_prompted_tasks(
        &mut self,
        prompt: String,
        start: project::TaskStart,
        plan: Vec<FanoutTask>,
        cx: &mut Context<Self>,
    ) {
        let integration_index = self
            .active_slot()
            .map(|slot| slot.repository_key().to_string())
            .and_then(|key| self.integration_slot_for(&key))
            .unwrap_or(self.project_sessions.active);
        // More than one means fan-out (line them up on the stage to compare, O23).
        let fanout = plan.len() > 1;
        let jobs = plan
            .into_iter()
            .map(|task| (prompt.clone(), task))
            .collect();
        self.create_tasks_in(integration_index, start, jobs, fanout, cx);
    }

    /// Cut tasks from requests (`jobs` = request and how to cut it for each task). Create worktrees
    /// **sequentially**, advancing each creation row. One failure does not stop the rest (the failed
    /// row gets a retry action). With `fanout`, line up the created tasks on the stage (side by side
    /// inside Fleet, or a toast with guidance outside it, O23).
    fn create_tasks_in(
        &mut self,
        integration_index: usize,
        start: project::TaskStart,
        jobs: Vec<(String, FanoutTask)>,
        fanout: bool,
        cx: &mut Context<Self>,
    ) {
        if jobs.is_empty() {
            return;
        }
        let Some(slot) = self.project_sessions.projects.get(integration_index) else {
            return;
        };
        let repository_key = slot.repository_key().to_string();
        let root = slot.worktree.root().to_path_buf();
        let host = slot.worktree.host().clone();
        // The first starts by fast-forwarding; the rest show a waiting row.
        let jobs: Vec<(u64, String, FanoutTask)> = jobs
            .into_iter()
            .enumerate()
            .map(|(position, (prompt, task))| {
                let stage = if position == 0 {
                    CreationStage::Syncing
                } else {
                    CreationStage::Waiting
                };
                let id =
                    self.begin_task_creation(&repository_key, &prompt, &start, task.clone(), stage);
                (id, prompt, task)
            })
            .collect();
        let turn = creation_turn(&repository_key, cx);
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            // Wait for the previous turn in the same repository (＋ Task or proposal row) to finish.
            let _turn = turn.lock().await;
            // First fast-forward the base (the integration target's checked-out branch) so tasks
            // aren't cut from a stale base (inspired by Orca's default-branch auto-sync,
            // 2026-08-30). On offline / dirty / diverged, silently continue from the current HEAD.
            let sync = {
                let host = host.clone();
                let root = root.clone();
                cx.background_executor()
                    .spawn(async move { project::sync_current_branch_on(host.as_ref(), &root) })
                    .await
            };
            // Err = the window closed during creation (created worktrees remain and appear as
            // external worktrees next time).
            if workspace
                .update(cx, |workspace, cx| workspace.report_base_sync(sync, cx))
                .is_err()
            {
                return;
            }
            let mut spaces = Vec::new();
            for (id, prompt, task) in jobs {
                match workspace.update(cx, |workspace, cx| {
                    workspace.enter_creation_stage(id, CreationStage::Worktree, cx)
                }) {
                    Err(_) => return,
                    Ok(false) => continue, // cancelled (nothing has been created yet)
                    Ok(true) => {}
                }
                let created = {
                    let host = host.clone();
                    let root = root.clone();
                    let start = start.clone();
                    let task = task.clone();
                    cx.background_executor()
                        .spawn(
                            async move { create_worktree_for(host.as_ref(), &root, &start, &task) },
                        )
                        .await
                };
                let created = match created {
                    Ok(created) => created,
                    Err(error) => {
                        if workspace
                            .update(cx, |workspace, cx| {
                                workspace.fail_task_creation(id, &error, cx)
                            })
                            .is_err()
                        {
                            return;
                        }
                        continue;
                    }
                };
                // Setup script. If cancelled, don't run it and discard (finish deletes it).
                let mut setup_failure = None;
                if created.run_setup {
                    let Ok(wanted) = workspace.update(cx, |workspace, cx| {
                        workspace.enter_creation_stage(id, CreationStage::Setup, cx)
                    }) else {
                        return;
                    };
                    if wanted {
                        let host = host.clone();
                        let root = root.clone();
                        let target = created.target.clone();
                        let branch = created.branch.clone();
                        setup_failure = cx
                            .background_executor()
                            .spawn(async move {
                                project::run_task_setup_on(host.as_ref(), &root, &target, &branch)
                                    .err()
                                    .map(|error| format!("{error:#}"))
                            })
                            .await;
                    }
                }
                let Ok(space) = workspace.update(cx, |workspace, cx| {
                    workspace.finish_task_creation(
                        id,
                        &host,
                        &root,
                        created,
                        setup_failure,
                        &prompt,
                        &task,
                        cx,
                    )
                }) else {
                    return;
                };
                spaces.extend(space);
            }
            workspace
                .update(cx, |workspace, cx| {
                    if fanout && !spaces.is_empty() {
                        workspace.show_fanout_on_stage(spaces, cx);
                    }
                    workspace.hint_fleet_mode_once(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Only notify when a fast-forward happened (reassurance that we cut from the latest). A skip is
    /// silent so creation isn't cluttered.
    pub(super) fn report_base_sync(
        &mut self,
        sync: project::BranchSyncOutcome,
        cx: &mut Context<Self>,
    ) {
        if let project::BranchSyncOutcome::FastForwarded {
            branch: base,
            commits,
        } = sync
        {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!(
                    "fleet.base_synced",
                    "branch" => &base,
                    "count" => commits
                )),
                accent,
                cx,
            );
        }
    }

    /// Add an in-progress row (returns its id).
    pub(super) fn begin_task_creation(
        &mut self,
        repository_key: &str,
        prompt: &str,
        start: &project::TaskStart,
        task: FanoutTask,
        stage: CreationStage,
    ) -> u64 {
        self.chrome.next_task_creation_id += 1;
        let id = self.chrome.next_task_creation_id;
        let first_line = prompt.lines().next().unwrap_or("").trim();
        let name = if !first_line.is_empty() {
            // Expand `:rocket:` to an emoji (O20, A08, same as task names).
            ui::emoji::expand_shortcodes(first_line)
        } else if !task.slug_source.trim().is_empty() {
            task.slug_source.trim().to_string()
        } else {
            i18n::t!("fleet.creating_untitled")
        };
        let title = match &task.title_suffix {
            Some(suffix) => format!("{name} · {suffix}"),
            None => name,
        };
        let parent = start
            .base
            .as_deref()
            .and_then(|base| self.task_for_branch(repository_key, base));
        self.chrome.task_creations.push(TaskCreation {
            id,
            repository_key: repository_key.to_string(),
            title: title.into(),
            stage,
            cancelled: false,
            prompt: prompt.to_string(),
            start: start.clone(),
            task,
            parent,
            proposal_row: None,
        });
        id
    }

    /// Which task in this repository has the given base branch (O21, A07, parent/child).
    /// Also works with a `refs/heads/` prefix. The integration target, another repository, or a
    /// commit hash is never treated as a parent.
    pub(crate) fn task_for_branch(&self, repository_key: &str, base: &str) -> Option<SpaceId> {
        let base = base.trim();
        let base = base.strip_prefix("refs/heads/").unwrap_or(base);
        self.project_sessions
            .projects
            .iter()
            .find(|slot| {
                slot.repository_key() == repository_key
                    && !slot.task_space.is_integration()
                    && slot.branch.as_deref().or(slot.worktree_branch.as_deref()) == Some(base)
            })
            .map(|slot| slot.task_space.id.clone())
    }

    /// Advance to the next stage. Returns false if the row is gone or cancelled (don't create or
    /// run anything).
    pub(super) fn enter_creation_stage(
        &mut self,
        id: u64,
        stage: CreationStage,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(creation) = self
            .chrome
            .task_creations
            .iter_mut()
            .find(|creation| creation.id == id)
        else {
            return false;
        };
        if creation.cancelled {
            return false;
        }
        creation.stage = stage;
        cx.notify();
        true
    }

    /// Worktree creation failed: mark the row "failed" and offer retry (remove it if cancelled).
    pub(super) fn fail_task_creation(
        &mut self,
        id: u64,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self
            .chrome
            .task_creations
            .iter()
            .position(|creation| creation.id == id)
        else {
            return;
        };
        if self.chrome.task_creations[position].cancelled {
            self.chrome.task_creations.remove(position);
            cx.notify();
            return;
        }
        let reason = format!("{error:#}");
        let first_line = reason.lines().next().unwrap_or("").trim().to_string();
        self.chrome.task_creations[position].stage = CreationStage::Failed(first_line.into());
        // Also notify with a toast as before, in case the sidebar isn't being watched (full text).
        let accent = self.accent();
        self.push_toast(SharedString::from(reason), accent, cx);
        cx.notify();
    }

    /// Turn a successfully created worktree into a task (discard if cancelled). Returns its
    /// TaskSpace.
    #[allow(clippy::too_many_arguments)]
    fn finish_task_creation(
        &mut self,
        id: u64,
        host: &Arc<dyn host::Host>,
        root: &Path,
        created: CreatedWorktree,
        setup_failure: Option<String>,
        prompt: &str,
        task: &FanoutTask,
        cx: &mut Context<Self>,
    ) -> Option<SpaceId> {
        let position = self
            .chrome
            .task_creations
            .iter()
            .position(|creation| creation.id == id);
        let cancelled =
            position.is_none_or(|position| self.chrome.task_creations[position].cancelled);
        let parent =
            position.and_then(|position| self.chrome.task_creations.remove(position).parent);
        cx.notify();
        if cancelled {
            self.discard_created_task(host.clone(), root.to_path_buf(), created, cx);
            return None;
        }
        let failure = join_failures(created.include_failure, setup_failure);
        self.register_created_task(
            host,
            created.target,
            created.branch,
            failure,
            prompt,
            task,
            parent,
            cx,
        )
    }

    /// Delete a cancelled task's worktree in the background. If deletion fails, show its location
    /// in a toast (the leftover worktree appears in the sidebar's "external worktrees").
    pub(super) fn discard_created_task(
        &mut self,
        host: Arc<dyn host::Host>,
        root: PathBuf,
        created: CreatedWorktree,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |workspace, cx| {
            let target = created.target.clone();
            let result = cx
                .background_executor()
                .spawn(async move { discard_worktree(host.as_ref(), &root, &created) })
                .await;
            // Err = the window closed while waiting.
            workspace
                .update(cx, |workspace, cx| {
                    if let Err(error) = result {
                        let accent = workspace.accent();
                        workspace.push_toast(
                            SharedString::from(i18n::t!(
                                "fleet.creating_discard_failed",
                                "path" => target.display(),
                                "error" => format!("{error:#}")
                            )),
                            accent,
                            cx,
                        );
                    }
                    workspace.forget_fleet_worktrees();
                    workspace.refresh_fleet_worktrees(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// The first thread got a name (O23, A23): for a task with a rename reservation, rename to
    /// `task/<slug>` from that name. If the name has no alphanumeric characters, get an English
    /// phrase from the default agent's one-shot generation (same hook as thread auto-naming; only
    /// when `agent_auto_name` is on). Done in the background; on failure, silently keep the current
    /// name (the worktree folder is not renamed, so a running agent's location doesn't move).
    pub(crate) fn rename_auto_branch(
        &mut self,
        session_index: usize,
        name: SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(session_index) else {
            return;
        };
        let space = slot.task_space.id.clone();
        let Some(auto) = self.chrome.auto_branches.remove(&space) else {
            return;
        };
        let direct = project::task_slug(&name);
        let template = if direct == "task" {
            let template = agent_panel::default_oneshot_template(cx)
                .filter(|_| settings::get(cx).agent_auto_name);
            let Some(template) = template else {
                return;
            };
            Some(template)
        } else {
            None
        };
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let excerpt = format!("{}\n{name}", slot.task_space.title);
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let slug = match template {
                        Some(template) => project::task_slug(&project::name_branch_on(
                            host.as_ref(),
                            &root,
                            &excerpt,
                            &template,
                        )?),
                        None => direct,
                    };
                    anyhow::ensure!(slug != "task", "could not make a branch-name source");
                    let stem = match &auto.suffix {
                        Some(suffix) => format!("{slug}-{suffix}"),
                        None => slug,
                    };
                    project::rename_task_branch_on(host.as_ref(), &root, &auto.branch, &stem)
                })
                .await;
            // Err = the window closed while waiting.
            workspace
                .update(cx, |workspace, cx| {
                    let renamed = match result {
                        Ok(renamed) => renamed,
                        Err(error) => {
                            eprintln!("keeping the task's current branch name: {error:#}");
                            return;
                        }
                    };
                    let Some(index) = workspace
                        .project_sessions
                        .projects
                        .iter()
                        .position(|slot| slot.task_space.id == space)
                    else {
                        return;
                    };
                    let slot = &mut workspace.project_sessions.projects[index];
                    slot.branch = Some(renamed.clone());
                    slot.worktree_branch = Some(renamed);
                    workspace.persist_task_space(index, cx);
                    workspace.refresh_git_status_for(index, cx);
                    workspace.forget_fleet_worktrees();
                    workspace.refresh_fleet_worktrees(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Row's ×: if waiting or fast-forwarding, remove without creating. If creation is underway,
    /// discard once the current stage finishes. If the row failed, close it.
    pub(crate) fn cancel_task_creation(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(position) = self
            .chrome
            .task_creations
            .iter()
            .position(|creation| creation.id == id)
        else {
            return;
        };
        match self.chrome.task_creations[position].stage {
            CreationStage::Waiting
            | CreationStage::Syncing
            | CreationStage::Failed(_)
            | CreationStage::Interrupted => {
                let creation = self.chrome.task_creations.remove(position);
                // For a Captain proposal row, record that it was stopped (don't restore it after a
                // restart, R09). Don't delete any worktree or task that was already created (they
                // remain as external worktrees/tasks).
                if let Some(record) = creation.proposal_row {
                    self.close_proposal_row(&record, cx);
                }
            }
            CreationStage::Worktree | CreationStage::Setup => {
                self.chrome.task_creations[position].cancelled = true;
            }
        }
        cx.notify();
    }

    /// "Retry" on a failed row: create again with the same input (from that row's repository
    /// integration target). Captain proposal rows (and "Resume" on an interrupted row) continue
    /// from the recorded stage (R09).
    pub(crate) fn retry_task_creation(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(position) = self
            .chrome
            .task_creations
            .iter()
            .position(|creation| creation.id == id)
        else {
            return;
        };
        if self.chrome.task_creations[position].proposal_row.is_some() {
            self.resume_proposal_row(id, cx);
            return;
        }
        if !matches!(
            self.chrome.task_creations[position].stage,
            CreationStage::Failed(_)
        ) {
            return;
        }
        let Some(integration_index) =
            self.integration_slot_for(&self.chrome.task_creations[position].repository_key)
        else {
            return;
        };
        let creation = self.chrome.task_creations.remove(position);
        self.create_tasks_in(
            integration_index,
            creation.start,
            vec![(creation.prompt, creation.task)],
            false,
            cx,
        );
    }

    /// Development helper (`MYCODER_FLEET_PROBE=creating`): seed in-progress rows at each stage
    /// (no worktree is actually created; this is for visually checking O20). Shows in the selected
    /// repository.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_seed_task_creations(&mut self, cx: &mut Context<Self>) {
        let Some(repository_key) = self
            .active_slot()
            .map(|slot| slot.repository_key().to_string())
        else {
            return;
        };
        let rows = [
            ("fix login screen copy", CreationStage::Worktree),
            ("bump dependencies", CreationStage::Setup),
            ("add API tests · Codex", CreationStage::Waiting),
            (
                "tidy up README",
                CreationStage::Failed(SharedString::from(
                    "fatal: 'task/readme' is already checked out",
                )),
            ),
        ];
        for (title, stage) in rows {
            let task = FanoutTask {
                slug_source: title.to_string(),
                branch: None,
                agent: None,
                title_suffix: None,
            };
            self.begin_task_creation(
                &repository_key,
                title,
                &project::TaskStart::default(),
                task,
                stage,
            );
        }
        cx.notify();
    }

    /// In-progress rows for the selected repository (shown before task rows).
    pub(super) fn render_task_creations(
        &self,
        repository_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(repository_key) = repository_key else {
            return Vec::new();
        };
        let theme = self.theme.clone();
        self.chrome
            .task_creations
            .iter()
            .filter(|creation| creation.repository_key == repository_key)
            .map(|creation| {
                let id = creation.id;
                let failed = matches!(creation.stage, CreationStage::Failed(_));
                let interrupted = creation.stage == CreationStage::Interrupted;
                let proposal_row = creation.proposal_row.as_ref();
                let (status, status_color) = match &creation.stage {
                    _ if creation.cancelled => (i18n::t!("fleet.creating_cancelling"), theme.fg2),
                    CreationStage::Waiting => (i18n::t!("fleet.creating_waiting"), theme.fg2),
                    CreationStage::Syncing => (i18n::t!("fleet.creating_sync"), theme.fg2),
                    CreationStage::Worktree => (i18n::t!("fleet.creating_worktree"), theme.fg2),
                    CreationStage::Setup => (i18n::t!("fleet.creating_setup"), theme.fg2),
                    CreationStage::Failed(reason) => (
                        i18n::t!("fleet.creating_failed", "reason" => reason),
                        theme.warn,
                    ),
                    CreationStage::Interrupted => (
                        i18n::t!(
                            "fleet.creating_interrupted",
                            "step" => proposal_row
                                .map(super::captain_proposals::interrupted_step_label)
                                .unwrap_or_default()
                        ),
                        theme.fg1,
                    ),
                };
                // ⚑ marks a row cut from a Captain proposal (same mark as a task row's `⚑`
                // ownership, but no color).
                let title = match proposal_row {
                    Some(_) => SharedString::from(format!("⚑ {}", creation.title)),
                    None => creation.title.clone(),
                };
                let retry_tip = match proposal_row {
                    Some(record) => super::captain_proposals::resume_tip(record, interrupted),
                    None => i18n::t!("fleet.creating_retry_tip"),
                };
                let button =
                    |element_id: (&'static str, usize), label: SharedString, tip: String| {
                        div()
                            .id(element_id)
                            .flex_none()
                            .px(px(5.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(10.))
                            .text_color(theme.fg1)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg2))
                            .child(label)
                            .tooltip(Tooltip::text(tip, theme.clone()))
                    };
                div()
                    .id(("fleet-creating-row", id as usize))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .min_h(px(40.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    // There is no task color yet (it is decided when opened in the rail), so the
                    // left bar uses the background color.
                    .child(
                        div()
                            .w(px(2.5))
                            .h(px(28.))
                            .rounded_full()
                            .bg(theme.border)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mt(px(3.))
                            .child(agent_panel::activity_dot(
                                ("fleet-creating-dot", id as usize),
                                9.0,
                                theme.fg2,
                                if failed || interrupted {
                                    agent_panel::ThreadActivity::Idle
                                } else {
                                    agent_panel::ThreadActivity::Working
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .text_color(theme.fg1)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(10.))
                                    .text_color(status_color)
                                    .child(SharedString::from(status)),
                            ),
                    )
                    .when(failed || interrupted, |row| {
                        let label = if interrupted {
                            i18n::t!("fleet.creating_resume")
                        } else {
                            i18n::t!("fleet.creating_retry")
                        };
                        row.child(
                            button(
                                ("fleet-creating-retry", id as usize),
                                SharedString::from(label),
                                retry_tip,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    this.retry_task_creation(id, cx);
                                }),
                            ),
                        )
                    })
                    .when(!creation.cancelled, |row| {
                        let tip = if proposal_row.is_some() && (failed || interrupted) {
                            i18n::t!("fleet.creating_proposal_discard_tip")
                        } else if failed {
                            i18n::t!("fleet.creating_dismiss_tip")
                        } else {
                            i18n::t!("fleet.creating_cancel_tip")
                        };
                        row.child(
                            button(
                                ("fleet-creating-cancel", id as usize),
                                SharedString::from("×"),
                                tip,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    this.cancel_task_creation(id, cx);
                                }),
                            ),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> std::process::Output {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("can start git")
    }

    fn branch_exists(repo: &Path, name: &str) -> bool {
        git(
            repo,
            &["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")],
        )
        .status
        .success()
    }

    /// Temp repository (one commit on main, already canonicalized) and settings file. Returns None
    /// if git is unavailable.
    fn scratch_repository(name: &str) -> Option<(PathBuf, PathBuf)> {
        let base = std::env::temp_dir().join(format!("mycoder_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        std::fs::create_dir_all(base.join("repo")).expect("can create the working folder");
        let base = paths::canonicalize(&base).expect("can canonicalize");
        let repo = base.join("repo");
        if !git(&repo, &["init", "-q", "-b", "main"]).status.success() {
            return None;
        }
        std::fs::write(repo.join("a.txt"), "1\n").expect("can write");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "first"]);
        std::fs::write(
            base.join("settings.json"),
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("can write settings");
        Some((base, repo))
    }

    /// A single task cut from an empty request (no agent is started; the name comes from the slug
    /// source).
    fn task(slug_source: &str, branch: Option<&str>) -> FanoutTask {
        FanoutTask {
            slug_source: slug_source.to_string(),
            branch: branch.map(str::to_string),
            agent: None,
            title_suffix: None,
        }
    }

    fn task_roots(workspace: &Workspace) -> Vec<PathBuf> {
        workspace
            .project_sessions
            .projects
            .iter()
            .map(|slot| slot.worktree.root().to_path_buf())
            .collect()
    }

    /// O23 (A23): only tasks with no explicit name and no slug derivable from the request reserve a
    /// rename. Fan-out keeps the agent's mark at the end.
    #[test]
    fn only_generic_auto_named_branches_are_reserved_for_renaming() {
        assert_eq!(
            auto_branch_plan(&task("???", None), "task/task"),
            Some(AutoBranch {
                branch: "task/task".to_string(),
                suffix: None
            })
        );
        assert_eq!(
            auto_branch_plan(&task("Fix the parser", None), "task/fix-the-parser"),
            None
        );
        assert_eq!(
            auto_branch_plan(&task("?", Some("feature/x")), "feature/x"),
            None
        );
        let fanout = FanoutTask {
            slug_source: "??? codex".to_string(),
            branch: None,
            agent: Some("Codex".to_string()),
            title_suffix: Some("Codex".to_string()),
        };
        assert_eq!(
            auto_branch_plan(&fanout, "task/codex"),
            Some(AutoBranch {
                branch: "task/codex".to_string(),
                suffix: Some("codex".to_string())
            })
        );
        let english = FanoutTask {
            slug_source: "Fix login codex".to_string(),
            ..fanout
        };
        assert_eq!(auto_branch_plan(&english, "task/fix-login-codex"), None);
    }

    /// O23 (A23): a reserved task is renamed to `task/<slug>` from the first thread's name (once).
    /// If the name has alphanumeric characters, one-shot generation isn't called (tests don't start
    /// an agent).
    #[gpui::test]
    fn a_generic_task_branch_takes_its_name_from_the_first_thread(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_branch_rename") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("???", None)],
                cx,
            );
        });
        cx.run_until_parked();
        let index = workspace.update_in(cx, |workspace, _window, _cx| {
            let index = workspace
                .project_sessions
                .projects
                .iter()
                .position(|slot| slot.branch.as_deref() == Some("task/task"))
                .expect("task/task task is created");
            assert_eq!(workspace.chrome.auto_branches.len(), 1, "reserves a rename");
            index
        });
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.rename_auto_branch(index, "Fix login redirect".into(), cx);
            assert!(
                workspace.chrome.auto_branches.is_empty(),
                "the reservation is used up after one rename"
            );
        });
        cx.run_until_parked();
        let root = workspace.update_in(cx, |workspace, _window, _cx| {
            let slot = &workspace.project_sessions.projects[index];
            assert_eq!(slot.branch.as_deref(), Some("task/fix-login-redirect"));
            slot.worktree.root().to_path_buf()
        });
        let head = git(&root, &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "task/fix-login-redirect"
        );
        assert!(!branch_exists(&repo, "task/task"));
        std::fs::remove_dir_all(&base).ok();
    }

    /// O21, A07: a task created from another task's branch is recorded as that task's child.
    #[gpui::test]
    fn a_task_cut_from_another_task_becomes_its_child(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_parent") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("API", None)],
                cx,
            );
        });
        cx.run_until_parked();
        let parent = workspace.update_in(cx, |workspace, window, cx| {
            let parent = workspace
                .project_sessions
                .projects
                .iter()
                .find(|slot| slot.branch.as_deref() == Some("task/api"))
                .map(|slot| slot.task_space.id.clone())
                .expect("task/api task is created");
            // Cut from the integration target (even when a parent task is selected, creation still
            // happens at the integration target).
            workspace.switch_project(0, window, cx);
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart {
                    base: Some("task/api".to_string()),
                    ..Default::default()
                },
                vec![task("API tests", None)],
                cx,
            );
            assert_eq!(
                workspace
                    .chrome
                    .task_creations
                    .first()
                    .and_then(|creation| creation.parent.clone()),
                Some(parent.clone()),
                "the parent is decided before creation (retry uses the same base)"
            );
            parent
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let child = workspace
                .project_sessions
                .projects
                .iter()
                .find(|slot| slot.branch.as_deref() == Some("task/api-tests"))
                .expect("task/api-tests task is created");
            assert_eq!(child.task_space.parent.as_ref(), Some(&parent));
            assert_eq!(
                child.task_space.to_record(child).parent.as_deref(),
                Some(parent.0.as_str()),
                "write it to the ledger"
            );
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// O21, A07: a task recreated in the same folder as a cleaned-up task does not inherit the old
    /// task's parent (the id is derived from the worktree location, so a leftover parent row in the
    /// ledger would make an unrelated task appear under the old parent).
    #[gpui::test]
    fn a_task_made_in_a_reused_folder_does_not_inherit_an_old_parent(
        cx: &mut gpui::TestAppContext,
    ) {
        let Some((base, repo)) = scratch_repository("task_parent_reuse") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let storage = storage::Storage::open(&base.join("mycoder.db")).expect("can open the DB");
        // Ledger row of a child task formerly in the same folder (task/api = `<repo>-worktrees/api`).
        let target = project::task_worktree_dir(&repo)
            .expect("there is a location")
            .join("api");
        let id = project::stable_worktree_id_on(host::LocalHost::shared().as_ref(), &target);
        storage
            .set_task_parent(&id, Some("space-old-parent"))
            .expect("can write");
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.persistence.storage = Some(storage.clone());
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("API", None)],
                cx,
            );
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let slot = workspace
                .project_sessions
                .projects
                .iter()
                .find(|slot| slot.branch.as_deref() == Some("task/api"))
                .expect("task/api task is created");
            assert_eq!(slot.task_space.id.as_str(), id, "same folder means same id");
            assert_eq!(slot.task_space.parent, None);
        });
        let record = storage
            .load_task_spaces()
            .expect("can read")
            .into_iter()
            .find(|record| record.id == id)
            .expect("is in the ledger");
        assert_eq!(record.parent, None, "the old parent row is removed");
        std::fs::remove_dir_all(&base).ok();
    }

    /// A row appears immediately after pressing the button, and is replaced by a task once the
    /// worktree is ready.
    #[gpui::test]
    fn a_new_task_shows_a_row_until_its_worktree_is_ready(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_creation_row") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("Fix the parser", None)],
                cx,
            );
            let creation = workspace
                .chrome
                .task_creations
                .first()
                .cloned()
                .expect("a row appears");
            assert_eq!(creation.title.as_ref(), "Fix the parser");
            assert_eq!(creation.stage, CreationStage::Syncing);
            assert_eq!(
                workspace
                    .render_task_creations(Some(&creation.repository_key), cx)
                    .len(),
                1,
                "renders as a row for the selected repository"
            );
            assert!(
                workspace
                    .render_task_creations(Some("other"), cx)
                    .is_empty(),
                "don't show rows for other repositories"
            );
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(
                workspace.chrome.task_creations.is_empty(),
                "the row disappears once created"
            );
            assert!(
                task_roots(workspace)
                    .iter()
                    .any(|root| root.ends_with("fix-the-parser")),
                "it became a task"
            );
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// A failed row stays with a reason, and "Retry" creates again with the same input after the
    /// problem is fixed.
    #[gpui::test]
    fn a_failed_creation_can_be_retried(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_creation_retry") else {
            return;
        };
        // A branch checked out by the integration target cannot be used in another worktree (git
        // refuses).
        assert!(git(&repo, &["switch", "-q", "-c", "feature/busy"])
            .status
            .success());
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("Busy", Some("feature/busy"))],
                cx,
            );
        });
        cx.run_until_parked();
        let id = workspace.update_in(cx, |workspace, _window, _cx| {
            let creation = workspace
                .chrome
                .task_creations
                .first()
                .cloned()
                .expect("the row remains");
            assert!(
                matches!(creation.stage, CreationStage::Failed(ref reason) if !reason.is_empty()),
                "{:?}",
                creation.stage
            );
            assert!(!task_roots(workspace)
                .iter()
                .any(|root| root.ends_with("feature-busy")));
            creation.id
        });
        // Fix it: switching the integration target back to main frees the branch for a worktree.
        assert!(git(&repo, &["switch", "-q", "main"]).status.success());
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.retry_task_creation(id, cx)
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(workspace.chrome.task_creations.is_empty());
            assert!(
                task_roots(workspace)
                    .iter()
                    .any(|root| root.ends_with("feature-busy")),
                "it became a task on the same branch"
            );
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// × on a row where nothing has been created yet (fast-forwarding or waiting) removes it
    /// immediately without creating anything.
    #[gpui::test]
    fn cancelling_before_the_worktree_creates_nothing(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_creation_cancel_early") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.create_prompted_tasks(
                String::new(),
                project::TaskStart::default(),
                vec![task("Keep", None), task("Never mind", None)],
                cx,
            );
            let stages: Vec<CreationStage> = workspace
                .chrome
                .task_creations
                .iter()
                .map(|creation| creation.stage.clone())
                .collect();
            assert_eq!(stages, [CreationStage::Syncing, CreationStage::Waiting]);
            let waiting = workspace.chrome.task_creations[1].id;
            workspace.cancel_task_creation(waiting, cx);
            assert_eq!(
                workspace.chrome.task_creations.len(),
                1,
                "removed immediately"
            );
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(workspace.chrome.task_creations.is_empty());
            let roots = task_roots(workspace);
            assert!(roots.iter().any(|root| root.ends_with("keep")));
            assert!(!roots.iter().any(|root| root.ends_with("never-mind")));
        });
        assert!(
            !base.join("repo-worktrees").join("never-mind").exists(),
            "no worktree was created either"
        );
        assert!(!branch_exists(&repo, "task/never-mind"));
        std::fs::remove_dir_all(&base).ok();
    }

    /// × during creation only marks the row; once the current stage finishes, the worktree and
    /// freshly cut branch are deleted without running setup (no task is created).
    #[gpui::test]
    fn a_task_cancelled_while_it_was_made_is_removed(cx: &mut gpui::TestAppContext) {
        let Some((base, repo)) = scratch_repository("task_creation_cancel_late") else {
            return;
        };
        cx.update(|cx| settings::init(Some(base.join("settings.json")), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        let host = host::LocalHost::shared();
        let changed_mind = task("Changed my mind", None);
        let created = create_worktree_for(
            host.as_ref(),
            &repo,
            &project::TaskStart::default(),
            &changed_mind,
        )
        .expect("can create a worktree");
        let target = created.target.clone();
        assert!(target.exists() && created.new_branch);
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let key = workspace.project_sessions.projects[0]
                .repository_key()
                .to_string();
            let id = workspace.begin_task_creation(
                &key,
                "",
                &project::TaskStart::default(),
                changed_mind.clone(),
                CreationStage::Worktree,
            );
            workspace.cancel_task_creation(id, cx);
            assert!(
                workspace.chrome.task_creations[0].cancelled,
                "only marks the row during creation"
            );
            assert!(
                !workspace.enter_creation_stage(id, CreationStage::Setup, cx),
                "don't run setup"
            );
            let space = workspace.finish_task_creation(
                id,
                &host,
                &repo,
                created,
                None,
                "",
                &changed_mind,
                cx,
            );
            assert!(space.is_none(), "don't create a task");
            assert!(workspace.chrome.task_creations.is_empty());
        });
        cx.run_until_parked();
        assert!(!target.exists(), "worktree was deleted");
        assert!(
            !branch_exists(&repo, "task/changed-my-mind"),
            "the freshly cut branch was deleted too"
        );
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(!task_roots(workspace).contains(&target));
        });
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn failures_from_both_steps_are_kept() {
        assert_eq!(join_failures(None, None), None);
        assert_eq!(join_failures(Some("a".into()), None), Some("a".into()));
        assert_eq!(join_failures(None, Some("b".into())), Some("b".into()));
        assert_eq!(
            join_failures(Some("a".into()), Some("b".into())),
            Some("a\nb".into())
        );
    }
}
