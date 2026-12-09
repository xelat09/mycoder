//! Fleet Sidebar (FLEET §3.2) — **List with Task as subject**.
//!
//! The old herd sidebar was "project heading + thread line", so worktree running in parallel was
//! I couldn't read how many there were or what I asked for. Here 1 row = 1 Task,
//! The reading order of “What I asked you to do → What now” is fixed in three columns.
//!
//! From top: Captain bar / repository heading / integration predecessor / Task row / + Task + legend.
//! **action-needed (`attention_queue`) will be relocated from air traffic control at F3** (§3.2-1 of this document).
//!
//! Only the formation of one repository selected on the rail will be issued (§3.1). Operation of other projects
//! The dots on the rail and the roll-up of statusbar are in charge, so don't mix them here.

use crate::workspace::*;

/// Task One row of material (fold into owned data before render. Do not borrow across `cx`).
struct TaskRow {
    project_index: usize,
    /// This Task (the key to parent-child connection and selection).
    space: SpaceId,
    /// The original Task (O21·A07) after cutting this Task.
    parent: Option<SpaceId>,
    /// Parent-child depth (0 = upper row/child is moved down one level and placed immediately after the parent). [`nest_task_rows`] is entered.
    depth: usize,
    title: SharedString,
    color: Hsla,
    branch: Option<SharedString>,
    activity: agent_panel::ThreadActivity,
    /// The last thing the human asked for (second row, no ✳ = LLM not generated).
    asked: Option<SharedString>,
    /// What the agent is doing now/how it ended (third row, Tier1 digest).
    digest: Option<SharedString>,
    tokens: u32,
    /// `+N −M` from base (caching of git updates; 0/0 and not retrieved are not output).
    shortstat: Option<(usize, usize)>,
    /// Time of the most recent request (Key for sorting "Recent" - O21).
    last_input_at_ms: Option<i64>,
    /// Task was created by approving breakdown proposal of Captain (`⚑`·FLEET §5.2 before the title).
    captain_origin: bool,
}

/// Task Row arrangement (O21). Default is rail order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FleetSort {
    #[default]
    Rail,
    /// From the most recent order, Task.
    Recent,
    /// action-needed (waiting for approval/questions) → Working → Completed/Unconfirmed → Quiet.
    Attention,
}

impl FleetSort {
    /// Each time you press it, it goes to the next (Rail → Recent → action-needed → Rail).
    fn next(self) -> Self {
        match self {
            FleetSort::Rail => FleetSort::Recent,
            FleetSort::Recent => FleetSort::Attention,
            FleetSort::Attention => FleetSort::Rail,
        }
    }

    fn label(self) -> String {
        match self {
            FleetSort::Rail => i18n::t!("fleet.sort_rail"),
            FleetSort::Recent => i18n::t!("fleet.sort_recent"),
            FleetSort::Attention => i18n::t!("fleet.sort_attention"),
        }
    }
}

/// Task Reorder lines (keep rail order between same keys).
fn sort_task_rows(rows: &mut [TaskRow], sort: FleetSort) {
    match sort {
        FleetSort::Rail => {}
        FleetSort::Recent => {
            rows.sort_by_key(|row| std::cmp::Reverse(row.last_input_at_ms.unwrap_or(i64::MIN)))
        }
        FleetSort::Attention => rows.sort_by_key(|row| std::cmp::Reverse(row.activity.urgency())),
    }
}

/// Parent and child (O21·A07): Move the child Task immediately after the parent and add depth. The current arrangement between siblings remains the same.
/// Children whose parents are not on the list (completed or filtered out) are displayed on the top row. Return the parent and child who formed a circle to the top row.
fn nest_task_rows(rows: Vec<TaskRow>) -> Vec<TaskRow> {
    let visible: std::collections::HashSet<SpaceId> =
        rows.iter().map(|row| row.space.clone()).collect();
    let is_root = |row: &TaskRow| {
        row.parent
            .as_ref()
            .is_none_or(|parent| !visible.contains(parent) || *parent == row.space)
    };
    let mut slots: Vec<Option<TaskRow>> = rows.into_iter().map(Some).collect();
    let mut nested = Vec::with_capacity(slots.len());
    // With depth priority, stack "self → child (current order)" from the top row.
    fn place(
        index: usize,
        depth: usize,
        slots: &mut Vec<Option<TaskRow>>,
        nested: &mut Vec<TaskRow>,
    ) {
        let Some(mut row) = slots[index].take() else {
            return;
        };
        row.depth = depth;
        let space = row.space.clone();
        nested.push(row);
        let children: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| {
                slot.as_ref()
                    .is_some_and(|child| child.parent.as_ref() == Some(&space))
            })
            .map(|(child, _)| child)
            .collect();
        for child in children {
            place(child, depth + 1, slots, nested);
        }
    }
    let roots: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.as_ref().is_some_and(is_root))
        .map(|(index, _)| index)
        .collect();
    for root in roots {
        place(root, 0, &mut slots, &mut nested);
    }
    // The remaining lines in the circle (the parent of A is B, the parent of B is A) go to the top.
    for index in 0..slots.len() {
        place(index, 0, &mut slots, &mut nested);
    }
    nested
}

/// When there are more than this number of Task, display a filter field (when there are few, just looking at the list is enough - O21).
const FLEET_FILTER_MIN_TASKS: usize = 6;

/// Task Does the row correspond to a term in the filter? (O21): Separate the terms with spaces and make sure that all terms match the name, branch,
/// What you asked for or what you are doing now is included in any of the following (ignoring uppercase and lowercase letters). If there are no words, everything will be correct.
fn task_row_matches(row: &TaskRow, query: &str) -> bool {
    let haystack = [
        Some(row.title.as_ref()),
        row.branch.as_deref(),
        row.asked.as_deref(),
        row.digest.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
    .to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

impl Workspace {
    /// The key of the repository that is currently being viewed as a formation (slot selected on the rail).
    pub(super) fn fleet_repository_key(&self) -> Option<String> {
        self.active_slot()
            .map(|slot| slot.repository_key().to_string())
    }

    /// Repository integration destination slot (`⌂`). When there are multiple slots that are treated as integration targets in the same repository (not `task/`)
    /// linked worktree opened with ⌘O), select the **main working tree** (not linked). If you don't have it
    /// The first integration destination (O21, previously only the sidebar selected the last one, and it was different from +Task, Captain).
    pub(crate) fn integration_slot_for(&self, key: &str) -> Option<usize> {
        let mut first = None;
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if slot.repository_key() != key || !slot.task_space.is_integration() {
                continue;
            }
            if !slot.task_space.linked {
                return Some(index);
            }
            first.get_or_insert(index);
        }
        first
    }

    /// reload with the worktree list of the selected repository in the background (O21 - redraw after reading).
    /// Go to read from the location of the integration destination (if not, select slot).
    pub(crate) fn refresh_fleet_worktrees(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.fleet_repository_key() else {
            return;
        };
        if matches!(self.chrome.fleet_worktrees.get(&key), Some(None)) {
            return; // While reading
        }
        let Some(slot) = self
            .integration_slot_for(&key)
            .or(Some(self.project_sessions.active))
            .and_then(|index| self.project_sessions.projects.get(index))
        else {
            return;
        };
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        self.chrome.fleet_worktrees.insert(key.clone(), None);
        cx.spawn(async move |workspace, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { project::git_worktrees_on(host.as_ref(), &root) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.chrome.fleet_worktrees.insert(key, Some(listed));
                cx.notify();
            });
        })
        .detach();
    }

    /// While issuing Fleet, if the list of selected repositories does not exist yet, read it (call from drawing).
    pub(crate) fn ensure_fleet_worktrees(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.fleet_repository_key() else {
            return;
        };
        if !self.chrome.fleet_worktrees.contains_key(&key) {
            self.refresh_fleet_worktrees(cx);
        }
    }

    /// Treat the list worktree as old (then reload when drawing the Fleet sidebar).
    pub(crate) fn forget_fleet_worktrees(&mut self) {
        self.chrome
            .fleet_worktrees
            .retain(|_, listed| listed.is_none());
    }

    /// Among worktree in the selected repository, those that are not on rails (those created outside of mycoder = Orca·
    /// Claude Code, `git worktree add` by hand, etc.) and those that are on the rail but are not Task (other than the integration destination).
    /// Returns `(path, branch, rail index)`. Empty if the list has not been read yet.
    pub(crate) fn external_worktrees(&self) -> Vec<(PathBuf, Option<String>, Option<usize>)> {
        let Some(key) = self.fleet_repository_key() else {
            return Vec::new();
        };
        let integration = self.integration_slot_for(&key);
        let canonical =
            |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let rail: Vec<(usize, PathBuf)> = self
            .project_sessions
            .projects
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.repository_key() == key)
            .map(|(index, slot)| (index, canonical(slot.worktree.root())))
            .collect();
        // Captain's breakdown proposal's interrupted row·worktree used by the row that could not be created is assumed by that row ("Resume" will change it to Task)
        // do). If I import it, it becomes another Task, which is inconsistent with the restart of the line, so I do not output it (R09).
        let claimed: Vec<PathBuf> = self
            .chrome
            .task_creations
            .iter()
            .filter(|creation| creation.repository_key == key)
            .filter_map(|creation| creation.proposal_row.as_ref()?.target.as_deref())
            .map(canonical)
            .collect();
        let mut rows = Vec::new();
        if let Some(Some(listed)) = self.chrome.fleet_worktrees.get(&key) {
            for worktree in listed {
                let path = canonical(&worktree.path);
                if claimed.contains(&path) {
                    continue;
                }
                match rail.iter().find(|(_, root)| *root == path) {
                    None => rows.push((worktree.path.clone(), worktree.branch.clone(), None)),
                    // It's on rails, but it's not Task or the integration target (I opened linked worktree, which is not `task/`, with ⌘O).
                    Some((index, _))
                        if Some(*index) != integration
                            && self.project_sessions.projects[*index]
                                .task_space
                                .is_integration() =>
                    {
                        rows.push((worktree.path.clone(), worktree.branch.clone(), Some(*index)))
                    }
                    Some(_) => {}
                }
            }
        }
        rows
    }

    /// Of Task on the rail, it disappeared from the list of git (it was changed to `git worktree remove` etc. outside of mycoder).
    pub(crate) fn vanished_worktree(&self, index: usize) -> bool {
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return false;
        };
        let Some(Some(listed)) = self.chrome.fleet_worktrees.get(slot.repository_key()) else {
            return false;
        };
        let canonical =
            |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let root = canonical(slot.worktree.root());
        !listed
            .iter()
            .any(|worktree| canonical(&worktree.path) == root)
    }

    /// Bring in external worktree (O21): open to rails and make it Task (regardless of branch name).
    /// Anything that is already on the rails (treated as an integration target) is changed to Task on the spot and left in ledger.
    pub(crate) fn adopt_worktree(
        &mut self,
        path: PathBuf,
        branch: Option<String>,
        rail_index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = rail_index {
            self.make_task_space(index, cx);
            cx.notify();
            return;
        }
        let host = self
            .fleet_repository_key()
            .and_then(|key| self.integration_slot_for(&key))
            .and_then(|index| self.project_sessions.projects.get(index))
            .map(|slot| slot.worktree.host().clone())
            .unwrap_or_else(host::LocalHost::shared);
        self.chrome.adopt_as_task.insert(path.clone());
        self.open_folder_in_rail(host, path, branch, cx);
    }

    /// Change rail slot to Task and leave it in ledger (O21/import).
    pub(crate) fn make_task_space(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.project_sessions.projects.get_mut(index) else {
            return;
        };
        slot.task_space.kind = SpaceKind::Task;
        if slot.task_space.base_oid.is_none() {
            slot.task_space.base_oid = slot.task_space.head_oid.clone();
        }
        let record = slot.task_space.to_record(slot);
        if let Some(storage) = self.persistence.storage.clone() {
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.upsert_task_space(&record) {
                        eprintln!("Imported worktree cannot be left in ledger: {error:#}");
                    }
                })
                .detach();
        }
        cx.notify();
    }

    /// ⌘ click on the Task line (O21, Windows / Linux is Ctrl): Add/remove from selection.
    pub(crate) fn toggle_fleet_selection(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        if let Some(position) = self
            .chrome
            .fleet_selection
            .iter()
            .position(|selected| selected == &space)
        {
            self.chrome.fleet_selection.remove(position);
        } else {
            self.chrome.fleet_selection.push(space.clone());
        }
        self.chrome.fleet_selection_anchor = Some(space);
        cx.notify();
    }

    /// Task ⇧ click on line: Selects from the starting point (the last line you pressed ⌘ / ⇧) to the line you pressed in the visible order.
    /// If the starting point is not visible, only the line you pressed is displayed.
    pub(crate) fn select_fleet_range(
        &mut self,
        order: &[SpaceId],
        space: SpaceId,
        cx: &mut Context<Self>,
    ) {
        let anchor = self
            .chrome
            .fleet_selection_anchor
            .clone()
            .unwrap_or_else(|| space.clone());
        let clicked = order.iter().position(|candidate| candidate == &space);
        let from = order.iter().position(|candidate| candidate == &anchor);
        self.chrome.fleet_selection = match (from, clicked) {
            (Some(from), Some(to)) => order[from.min(to)..=from.max(to)].to_vec(),
            _ => vec![space.clone()],
        };
        if self.chrome.fleet_selection_anchor.is_none() {
            self.chrome.fleet_selection_anchor = Some(space);
        }
        cx.notify();
    }

    /// Deselect (normal click, after bulk operation, × button).
    pub(crate) fn clear_fleet_selection(&mut self, cx: &mut Context<Self>) {
        if self.chrome.fleet_selection.is_empty() && self.chrome.fleet_selection_anchor.is_none() {
            return;
        }
        self.chrome.fleet_selection.clear();
        self.chrome.fleet_selection_anchor = None;
        cx.notify();
    }

    /// Rest all together: Stop the selected Task silent agent (the conversation will remain, and the next time you send it, it will continue).
    pub(crate) fn rest_selected_tasks(&mut self, spaces: &[SpaceId], cx: &mut Context<Self>) {
        let sessions: Vec<usize> = spaces
            .iter()
            .filter_map(|space| self.session_index_for_space(space))
            .collect();
        let stopped: usize = sessions
            .into_iter()
            .map(|index| self.stop_quiet_agents_of(index, cx))
            .sum();
        self.report_stopped_agents(stopped, cx);
        self.clear_fleet_selection(cx);
    }

    /// Descendants of Task (O21, A07): Only Task that is open and not closed, in descending order. It will stop even if you are in a circle.
    pub(crate) fn task_descendants(&self, space: &SpaceId) -> Vec<SpaceId> {
        let mut found: Vec<SpaceId> = Vec::new();
        let mut frontier = vec![space.clone()];
        while let Some(current) = frontier.pop() {
            for slot in &self.project_sessions.projects {
                let id = &slot.task_space.id;
                if slot.task_space.parent.as_ref() == Some(&current)
                    && id != space
                    && slot.task_space.phase != TaskPhase::Archived
                    && !found.contains(id)
                {
                    found.push(id.clone());
                    frontier.push(id.clone());
                }
            }
        }
        found
    }

    /// Let it rest (``let it rest''): Also stop the quiet agent of Task and its descendant Task (O21·A07).
    pub(crate) fn rest_task_family(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let mut sessions = vec![session_index];
        if let Some(space) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.task_space.id.clone())
        {
            sessions.extend(
                self.task_descendants(&space)
                    .iter()
                    .filter_map(|space| self.session_index_for_space(space)),
            );
        }
        let stopped: usize = sessions
            .into_iter()
            .map(|index| self.stop_quiet_agents_of(index, cx))
            .sum();
        self.report_stopped_agents(stopped, cx);
    }

    /// Arrange them all together on the stage (up to the first 3 pieces/3 frames for the stage).
    pub(crate) fn stage_selected_tasks(&mut self, spaces: &[SpaceId], cx: &mut Context<Self>) {
        let known: Vec<SpaceId> = spaces
            .iter()
            .filter(|space| self.session_index_for_space(space).is_some())
            .cloned()
            .collect();
        if known.is_empty() {
            return;
        }
        if known.len() > 3 {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!(
                    "fleet.selection_stage_first",
                    "count" => known.len()
                )),
                accent,
                cx,
            );
        }
        self.chrome.stage_pinned = known.into_iter().take(3).collect();
        self.chrome.stage_columns = self.chrome.stage_pinned.len().max(2);
        // The pin remains in the windows session (across reboots/O21).
        self.save_state(cx);
        self.clear_fleet_selection(cx);
    }

    /// cleanup all at once: Open the cleanup screen (O22) with the selected Task marked. before erasing
    /// Count what you lose (uncommitted changes/unintegrated commits) there.
    pub(crate) fn cleanup_selected_tasks(
        &mut self,
        spaces: &[SpaceId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_cleanup(&ShowCleanup, window, cx);
        self.select_cleanup_rows(spaces);
        self.clear_fleet_selection(cx);
    }

    /// Fleet ⌘⌫ / Delete (O21·A26) in the sidebar: Mark the selected Task (if not, Task in the front)
    /// Open the cleanup screen. Check on the screen before erasing it (you cannot erase it with a single key). The merged destination (⌂) is not applicable.
    pub(crate) fn cleanup_task_action(
        &mut self,
        _: &CleanupTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chrome.fleet_mode {
            return;
        }
        let spaces = if self.chrome.fleet_selection.is_empty() {
            let Some(slot) = self
                .active_slot()
                .filter(|slot| !slot.task_space.is_integration())
            else {
                return;
            };
            vec![slot.task_space.id.clone()]
        } else {
            self.chrome.fleet_selection.clone()
        };
        self.cleanup_selected_tasks(&spaces, window, cx);
    }

    /// Remove Task of worktree who disappeared from the rail (O21·``cleanup'').
    pub(crate) fn forget_vanished_task(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        let space = slot.task_space.id.clone();
        self.remove_fleet_cells_for(&space);
        self.remove_project_slot(index, window, cx);
        self.forget_fleet_worktrees();
    }

    /// Post it to the Captain thread (the thread of panel, which is the integration destination). ⌘0 / Captain Bar/Bridge ⚑ Tab
    /// (FLEET §3.6). If you have not yet been appointed, display the appointment screen in the bridge conversation pane (§5.7).
    pub(crate) fn focus_captain(
        &mut self,
        _: &FocusCaptain,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.fleet_repository_key() else {
            return;
        };
        let Some(index) = self.integration_slot_for(&key) else {
            return;
        };
        self.chrome.fleet_mode = true;
        self.chrome.stage_columns = 1;
        if settings::get(cx).captain_agent.is_none() {
            // If you have not yet been appointed, display the "Appoint" screen in the conversation pane of the bridge (do not skip to settings, §5.7).
            self.chrome.captain_appointing = true;
            self.seed_fleet_cells(cx);
            self.switch_project(index, window, cx);
            if !self.stage_card_is_wide() {
                self.set_stage_side(index, None, cx);
            }
            cx.notify();
            return;
        }
        self.chrome.captain_appointing = false;
        // Place the seat (tools = MCP for Captain, authority questions are answered by mycoder) and the introduction to the front (§5.8).
        let Some((panel, thread)) = self.ensure_captain_thread(index, cx) else {
            return;
        };
        self.project_sessions.sessions[index].agent_panel = panel.clone();
        panel.update(cx, |panel, cx| panel.focus_thread(thread, cx));
        self.reveal_agent_in_fleet(index, thread, window, cx);
    }

    /// Captain bar (§3.2-0·Top row 46px). **Do not mix Task line order** (because it is not Task).
    fn render_captain_bar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let agent = settings::get(cx).captain_agent.clone();
        // 2nd line = last orchestration 1 line (✳ = LLM generation mark). If not, just a word about your role.
        let last = self
            .notifications
            .news
            .iter()
            .find(|item| item.kind == NewsKind::Captain)
            .map(|item| item.text.clone());
        let shortcut = Self::shortcut_label_for("workspace::FocusCaptain").unwrap_or_default();
        // Rightmost token = Captain Usage amount of context of thread (same format as Task line, unassigned/does not issue if there is no thread).
        let tokens = self.captain_tokens(cx).map(|tokens| {
            if tokens == 0 {
                SharedString::from("—")
            } else {
                SharedString::from(agent_panel::human_tokens(tokens))
            }
        });
        div()
            .id("fleet-captain-bar")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(46.))
            .px(px(10.))
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg2))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(if agent.is_some() { accent } else { theme.fg2 })
                    .child("⚑"),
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
                            .flex()
                            .items_baseline()
                            .gap(px(5.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(i18n::t!("captain.title"))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.))
                                    .text_color(theme.fg2)
                                    .child(match &agent {
                                        Some(agent) => SharedString::from(agent.clone()),
                                        None => SharedString::from(i18n::t!("captain.appoint")),
                                    }),
                            ),
                    )
                    // The last orchestration (✳ Terracotta = LLM Seal/Discipline of Generation). Unappointed/No orchestration will not be issued.
                    .when_some(last.filter(|_| agent.is_some()), |element, last| {
                        element.child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(9.))
                                        .text_color(theme_core::claude_bullet())
                                        .child("✳"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(9.5))
                                        .text_color(theme.fg2)
                                        .child(last),
                                ),
                        )
                    }),
            )
            // The right edge is in the same order as the Task line (top = token / bottom = key).
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(2.))
                    .when_some(tokens, |element, tokens| {
                        element.child(div().text_size(px(10.)).text_color(theme.fg2).child(tokens))
                    })
                    .when(!shortcut.is_empty(), |element| {
                        element.child(
                            div()
                                .text_size(px(9.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(shortcut)),
                        )
                    }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.focus_captain(&FocusCaptain, window, cx)
                }),
            )
            .into_any_element()
    }

    /// Σ of statusbar (FLEET §5.6·statusbar of `fleet-v2.html`): Total number in the sidebar =
    /// Task row (all before filtering) + Captain bar. Captain lives in the integration destination and does not fit in the Task line, so adding
    /// Just this one time (normal conversations at the destination are not counted). Each amount is context usage, not the cumulative amount used.
    pub(super) fn fleet_tokens_total(&self, cx: &App) -> u32 {
        let (_, rows, _) = self.fleet_sidebar_rows(cx);
        rows.iter()
            .map(|row| row.tokens)
            .fold(self.captain_tokens(cx).unwrap_or(0), u32::saturating_add)
    }

    /// Collect the material to be displayed in the sidebar in one pass (so that you can cut it out from render and inspect it).
    /// Returns `(integration row, Task rows, number of integrations today)`. **Only for the repository selected on the rail**.
    fn fleet_sidebar_rows(
        &self,
        cx: &App,
    ) -> (
        Option<(usize, SharedString, Hsla, Option<SharedString>)>,
        Vec<TaskRow>,
        usize,
    ) {
        use agent_panel::ThreadActivity;
        let key = self.fleet_repository_key();
        let integration_index = key
            .as_deref()
            .and_then(|key| self.integration_slot_for(key));
        let mut integration: Option<(usize, SharedString, Hsla, Option<SharedString>)> = None;
        let mut rows: Vec<TaskRow> = Vec::new();
        let mut integrated_today = 0usize;
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if key.as_deref() != Some(slot.repository_key()) {
                continue; // Do not issue formations from other repositories (§3.1)
            }
            let branch = slot
                .branch
                .clone()
                .or_else(|| slot.worktree_branch.clone())
                .map(SharedString::from);
            if slot.task_space.is_integration() {
                // The integration destination is the main work tree (O21). slot handled by other integration destinations appears in "External worktree".
                if Some(index) == integration_index {
                    integration = Some((index, slot.name.clone(), slot.color, branch));
                }
                continue;
            }
            if slot.task_space.phase == TaskPhase::Archived {
                continue; // Archived disappears from sidebar (existing discipline)
            }
            if slot.task_space.phase == TaskPhase::Integrated {
                integrated_today += 1;
            }
            let Some(session) = self.project_sessions.sessions.get(index) else {
                continue;
            };
            let statuses = session.agent_statuses(cx);
            // State of Task = **most urgent thread** for that worktree (1 Task = 1 row, so collapse).
            let lead = statuses
                .iter()
                .max_by_key(|(_, _, status)| status.activity.urgency());
            rows.push(TaskRow {
                project_index: index,
                space: slot.task_space.id.clone(),
                parent: slot.task_space.parent.clone(),
                depth: 0,
                title: slot.task_space.title.clone(),
                color: slot.color,
                branch,
                activity: lead.map_or(ThreadActivity::Idle, |(_, _, status)| status.activity),
                asked: lead.and_then(|(_, _, status)| status.last_prompt.clone()),
                digest: slot
                    .task_space
                    .result_summary
                    .clone()
                    .or_else(|| lead.and_then(|(_, _, status)| status.digest.clone())),
                tokens: statuses
                    .iter()
                    .map(|(_, _, status)| status.tokens_used)
                    .sum(),
                shortstat: self
                    .project_sessions
                    .sessions
                    .get(index)
                    .and_then(|session| session.repository.shortstat()),
                last_input_at_ms: statuses
                    .iter()
                    .filter_map(|(_, _, status)| status.last_input_at_ms)
                    .max(),
                captain_origin: slot.task_space.captain_origin,
            });
        }
        (integration, rows, integrated_today)
    }

    /// Filter field for Task (O21). `⌕` + 1 line input (placeholder "Filter Task").
    /// Multi-select operations (O21): `select N · pause · place on stage · cleanup… · ×`.
    fn render_fleet_selection_bar(
        &self,
        selected: Rc<[SpaceId]>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let chip = |id: &'static str, label: SharedString, tip: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(3.))
                .border_1()
                .border_color(theme.border)
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg2))
                .child(label)
                .tooltip(Tooltip::text(tip, theme.clone()))
        };
        let rest = selected.clone();
        let stage = selected.clone();
        let cleanup = selected.clone();
        div()
            .id("fleet-selection-bar")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(5.))
            .mx(px(8.))
            .my(px(3.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .text_size(px(10.5))
            .child(
                div()
                    .flex_none()
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!(
                        "fleet.selection_count",
                        "n" => selected.len()
                    ))),
            )
            .child(div().flex_1())
            .child(
                chip(
                    "fleet-selection-rest",
                    SharedString::from(i18n::t!("fleet.cleanup_sleep")),
                    i18n::t!("fleet.selection_rest_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.rest_selected_tasks(&rest, cx);
                    }),
                ),
            )
            .child(
                chip(
                    "fleet-selection-stage",
                    SharedString::from(i18n::t!("fleet.selection_stage")),
                    i18n::t!("fleet.selection_stage_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.stage_selected_tasks(&stage, cx);
                    }),
                ),
            )
            .child(
                chip(
                    "fleet-selection-cleanup",
                    SharedString::from(i18n::t!("fleet.selection_cleanup")),
                    i18n::t!("fleet.selection_cleanup_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.cleanup_selected_tasks(&cleanup, window, cx);
                    }),
                ),
            )
            .child(
                chip(
                    "fleet-selection-clear",
                    SharedString::from("×"),
                    i18n::t!("fleet.selection_clear_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.clear_fleet_selection(cx);
                    }),
                ),
            )
            .into_any_element()
    }

    fn render_fleet_filter(&self, filtering: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        div()
            .mx(px(8.))
            .my(px(4.))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.5))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    // If you don't give a height, it will collapse into one line and no characters will appear (same as the search field in the Chat list).
                    .h(px(18.))
                    .child(self.chrome.fleet_filter.clone())
                    .when(
                        !filtering && self.chrome.fleet_filter_query.is_empty(),
                        |field| {
                            field.child(
                                div()
                                    .absolute()
                                    .top(px(0.))
                                    .left(px(1.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(i18n::t!(
                                        "fleet.filter_placeholder"
                                    ))),
                            )
                        },
                    ),
            )
            // Sorting (O21): Every time you press Rail → Recent → action-needed.
            .child(
                div()
                    .id("fleet-sort")
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0))
                    .child(SharedString::from(self.chrome.fleet_sort.label()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.chrome.fleet_sort = this.chrome.fleet_sort.next();
                            cx.notify();
                        }),
                    ),
            )
            .into_any_element()
    }

    /// Fleet Sidebar body.
    pub(crate) fn render_fleet_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use agent_panel::ThreadActivity;
        let theme = self.theme.clone();
        let (integration, rows, integrated_today) = self.fleet_sidebar_rows(cx);
        // The number of headings is all before narrowing down (the narrowing is only on the presentation - O21).
        let total_tasks = rows.len();
        let filtering = !self.chrome.fleet_filter_query.trim().is_empty();
        let show_filter = filtering || total_tasks >= FLEET_FILTER_MIN_TASKS;
        let mut rows: Vec<TaskRow> = rows
            .into_iter()
            .filter(|row| task_row_matches(row, &self.chrome.fleet_filter_query))
            .collect();
        sort_task_rows(&mut rows, self.chrome.fleet_sort);
        // The child Task is issued one step lower than the parent (O21·A07).
        let rows = nest_task_rows(rows);
        // The visible sequence (⇧ click range) and the selected Task (multiple selection/O21).
        let order: Rc<[SpaceId]> = rows.iter().map(|row| row.space.clone()).collect();
        let selected: Rc<[SpaceId]> = self
            .chrome
            .fleet_selection
            .iter()
            .filter(|space| order.contains(space))
            .cloned()
            .collect();

        let mut list = div()
            .id("fleet-task-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            // Redraws when moved with the wheel (auto-hidden scrollbar follows).
            .track_scroll(&self.chrome.fleet_task_scroll)
            .on_scroll(cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()))
            .py(px(2.));

        // ① Repository heading (● Name ⎇ Destination branch · N Tasks).
        if let Some((_, name, color, branch)) = &integration {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(3.))
                    .child(div().size(px(7.)).rounded_full().bg(*color).flex_none())
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg1)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .when_some(branch.clone(), |element, branch| {
                                element.child(SharedString::from(format!("⎇ {branch}")))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(9.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(
                                i18n::t!("fleet.tasks_count", "n" => total_tasks),
                            )),
                    ),
            );
        }

        // ② Integration precedence (⌂ main · Integration destination · Protection). After Captain and before Task line (§3.2-3).
        if let Some((index, _, color, branch)) = integration.clone() {
            let branch_label = branch.unwrap_or_else(|| SharedString::from("main"));
            list = list.child(
                div()
                    .id("fleet-integration-row")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(ui::row_height(cx, 38.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(color)
                            .child("⌂"),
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
                                    .text_size(px(12.))
                                    .text_color(theme.fg0)
                                    .child(branch_label),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(i18n::t!(
                                        "fleet.integration_sub",
                                        "branched" => total_tasks,
                                        "integrated" => integrated_today
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(9.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("fleet.integration_row"))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            this.chrome.captain_appointing = false;
                            this.switch_project(index, window, cx);
                        }),
                    ),
            );
        }

        // Filter field for Task (O21): Only when there are many Task or while it is written.
        if show_filter {
            list = list.child(self.render_fleet_filter(filtering, cx));
            if filtering && rows.is_empty() {
                list = list.child(
                    div()
                        .px(px(12.))
                        .py(px(6.))
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("fleet.filter_none"))),
                );
            }
        }

        // Creating Task (O20): worktree and until the preparation script is finished. cancel·With redo.
        let repository_key = self.fleet_repository_key();
        list = list.children(self.render_task_creations(repository_key.as_deref(), cx));

        // Multiple selection operations (O21): Display above the Task line only while selected.
        if !selected.is_empty() {
            list = list.child(self.render_fleet_selection_bar(selected.clone(), cx));
        }

        // ③ Task line (3 stages fixed, §3.2-3).
        for (seq, row) in rows.iter().enumerate() {
            let project_index = row.project_index;
            let space = order[seq].clone();
            let is_selected = selected.contains(&space);
            let order = order.clone();
            let color = row.color;
            let tokens = if row.tokens == 0 {
                SharedString::from("—")
            } else {
                SharedString::from(agent_panel::human_tokens(row.tokens))
            };
            let renaming_editor = self
                .chrome
                .task_renaming
                .as_ref()
                .filter(|renaming| {
                    renaming.index == project_index && renaming.site == RenameSite::Herd
                })
                .map(|renaming| renaming.editor.clone());
            list = list.child(
                div()
                    .id(("fleet-task-row", seq))
                    .group("fleet-task-row")
                    .relative()
                    .overflow_hidden()
                    .children(agent_panel::thread_state_layers(
                        format!("fleet-task-state-{seq}"),
                        &theme,
                        color,
                        row.activity,
                        false,
                        agent_panel::StateEdge::Left,
                        self.window_active && !cx.reduce_motion(),
                    ))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    // Line packing level (O27/`density`).
                    .min_h(ui::row_height(cx, 54.))
                    // The child Task is lowered to the right one step at a time (O21·A07).
                    .pl(px(8. + 14. * row.depth as f32))
                    .pr(px(8.))
                    .py(ui::row_padding(cx, 5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    // Raise the background of the selected row by one step (do not use hue/do not color the selected surface).
                    .when(is_selected, |row| row.bg(theme.bg3))
                    .when(row.depth > 0, |line| {
                        line.child(
                            div()
                                .flex_none()
                                .mt(px(1.))
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child("↳"),
                        )
                    })
                    // Left 2px Task color bar (attribution = Which Task? UI-SPEC §11).
                    .child(
                        div()
                            .w(px(2.5))
                            .h(px(40.))
                            .rounded_full()
                            .bg(color)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mt(px(3.))
                            .child(agent_panel::activity_dot(
                                ("fleet-task-dot", seq),
                                9.0,
                                color,
                                row.activity,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            // 1st row: Name + ⎇ branch. Double-click to rename (existing).
                            // Do not put gap: Even when the branch name is reduced to width 0, only gap remains, and the name is changed accordingly.
                            // The last character is missing. The separator is a space at the beginning of the branch name (if you shorten it, it will disappear together).
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .child(match renaming_editor {
                                        Some(editor) => div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(20.))
                                            .child(editor)
                                            .into_any_element(),
                                        // The name will be shortened (`flex_none` will overlap when the right lump becomes fat).
                                        None => div()
                                            .flex_initial()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(12.))
                                            .text_color(theme.fg0)
                                            // ⚑ attribution is indicated by shape (no color = color is only for identification / UI-SPEC §1.3).
                                            .child(if row.captain_origin {
                                                SharedString::from(format!("⚑ {}", row.title))
                                            } else {
                                                row.title.clone()
                                            })
                                            .into_any_element(),
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(10.))
                                            .text_color(theme.fg2)
                                            .when_some(row.branch.clone(), |element, branch| {
                                                element.child(SharedString::from(format!(
                                                    "  ⎇ {branch}"
                                                )))
                                            }),
                                    ),
                            )
                            // Second row: “What I asked for.” Since it is a human utterance, do not add a ✳ and use `›` to quote it.
                            // For long sentences, **fill in from the beginning** (in instructions, the business comes first).
                            .when_some(row.asked.clone(), |element, asked| {
                                element.child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(10.))
                                        .text_color(theme.fg1)
                                        .child(SharedString::from(
                                            i18n::t!("fleet.asked", "text" => asked),
                                        )),
                                )
                            })
                            // 3rd row: digest (what you just did/how it ended).
                            .when_some(row.digest.clone(), |element, digest| {
                                element.child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(9.5))
                                        .text_color(theme.fg2)
                                        .child(digest),
                                )
                            })
                            // worktree was erased outside mycoder (O21). Pull out the conductor to remove from the rail.
                            .when(self.vanished_worktree(project_index), |element| {
                                element.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_size(px(10.))
                                        .child(
                                            div()
                                                .text_color(theme.warn)
                                                .child(SharedString::from(i18n::t!(
                                                    "fleet.worktree_vanished"
                                                ))),
                                        )
                                        .child(
                                            div()
                                                .id(("fleet-task-forget", seq))
                                                .px(px(5.))
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(theme.border)
                                                .text_color(theme.fg1)
                                                .cursor_pointer()
                                                .hover(|style| style.bg(theme.bg2))
                                                .child(SharedString::from(i18n::t!(
                                                    "fleet.worktree_forget"
                                                )))
                                                .tooltip(Tooltip::text(
                                                    i18n::t!("fleet.worktree_forget_tip"),
                                                    theme.clone(),
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        move |this, _: &MouseDownEvent, window, cx| {
                                                            cx.stop_propagation();
                                                            this.forget_vanished_task(
                                                                project_index,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ),
                                                ),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .child(div().text_size(px(10.)).text_color(theme.fg2).child(tokens))
                            // `+N −M` is a separate column (if you put it on the same line as the token, the name will be crushed in the sidebar of 256px).
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .children(self.shortstat_chips(row.shortstat)),
                            ),
                    )
                    .child(div().id(("stage-pin", seq)).flex_none().text_size(px(12.)).text_color(color).cursor_pointer().child("◫")
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let space = this.project_sessions.projects[project_index].task_space.id.clone();
                            this.toggle_stage_pin(space, cx);
                        })))
                    // 🗑 Delete worktree (appears on hover/delegates to "Count what you lose" confirmation).
                    .child(
                        div()
                            .id(("fleet-task-trash", seq))
                            .group("fleet-task-trash")
                            .flex_none()
                            .invisible()
                            .group_hover("fleet-task-row", |style| style.visible())
                            .size(px(17.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .hover(|style| style.bg(theme.bg2))
                            .child(
                                svg()
                                    .path("icons/trash-2.svg")
                                    .size(px(10.))
                                    .text_color(theme.fg2)
                                    .group_hover("fleet-task-trash", |style| {
                                        style.text_color(theme.err)
                                    }),
                            )
                            .tooltip(Tooltip::text(
                                i18n::t!("fleet.delete_worktree_tip"),
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.request_worktree_delete(project_index, false, window, cx);
                                }),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            // ⌘(Windows / Linux is Ctrl) = Add / Remove from selection·⇧ = Range (O21).
                            if event.modifiers.secondary(cx) {
                                this.toggle_fleet_selection(space.clone(), cx);
                                return;
                            }
                            if event.modifiers.shift {
                                this.select_fleet_range(&order, space.clone(), cx);
                                return;
                            }
                            this.clear_fleet_selection(cx);
                            if event.click_count == 2 {
                                this.start_task_rename(project_index, RenameSite::Herd, window, cx);
                                return;
                            }
                            this.switch_project(project_index, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.open_rail_menu(project_index, event.position, cx);
                        }),
                    ),
            );
        }

        // ③' External worktree (O21): worktree in this repository that is not Task.
        // Items made outside of mycoder (Orca, Claude Code, `git worktree add` by hand) are also picked up from the list of git.
        let external = self.external_worktrees();
        if !external.is_empty() {
            let hidden = self.chrome.hide_external_worktrees;
            list = list.child(
                div()
                    .id("fleet-external-header")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(10.))
                    .pt(px(10.))
                    .pb(px(3.))
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg1))
                    .child(if hidden { "▸" } else { "▾" })
                    .child(SharedString::from(i18n::t!(
                        "fleet.external_header",
                        "count" => external.len()
                    )))
                    .tooltip(Tooltip::text(i18n::t!("fleet.external_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                            this.chrome.hide_external_worktrees =
                                !this.chrome.hide_external_worktrees;
                            cx.notify();
                        }),
                    ),
            );
            if !hidden {
                for (seq, (path, branch, rail_index)) in external.into_iter().enumerate() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    let detail = branch
                        .clone()
                        .map_or_else(|| "(detached)".to_string(), |branch| format!("⎇ {branch}"));
                    let adopt_path = path.clone();
                    let adopt_branch = branch.clone();
                    list = list.child(
                        div()
                            .id(("fleet-external-row", seq))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_h(ui::row_height(cx, 30.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .hover(|style| style.bg(theme.bg3))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child("◌"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(11.5))
                                            .text_color(theme.fg1)
                                            .child(SharedString::from(name)),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(9.5))
                                            .text_color(theme.fg2)
                                            .child(SharedString::from(detail)),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("fleet-external-adopt", seq))
                                    .flex_none()
                                    .px(px(6.))
                                    .h(px(20.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.5))
                                    .text_color(theme.fg1)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                                    .child(SharedString::from(i18n::t!("fleet.external_adopt")))
                                    .tooltip(Tooltip::text(
                                        i18n::t!("fleet.external_adopt_tip"),
                                        theme.clone(),
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, _: &MouseDownEvent, _window, cx| {
                                                cx.stop_propagation();
                                                this.adopt_worktree(
                                                    adopt_path.clone(),
                                                    adopt_branch.clone(),
                                                    rail_index,
                                                    cx,
                                                );
                                            },
                                        ),
                                    ),
                            ),
                    );
                }
            }
        }

        let body = if rows.is_empty() && integration.is_none() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px(px(16.))
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("herd.empty")))
                .into_any_element()
        } else {
            // Wrap it with relative and overlay the auto-hidden scrollbar on the right edge.
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list)
                .child(ui::scrollbar(
                    "fleet-task-scrollbar",
                    ui::ScrollTarget::Div(self.chrome.fleet_task_scroll.clone()),
                    &self.chrome.fleet_task_scrollbar,
                    &theme,
                    window,
                ))
                .into_any_element()
        };

        // ④ + Task and legend (**Explanation of the shape**·The color is used for identification, so use a neutral color·UI-SPEC §11).
        let neutral = theme.fg2;
        let legend_states = [
            ThreadActivity::Working,
            ThreadActivity::Blocked,
            ThreadActivity::Done { interrupted: false },
            ThreadActivity::Idle,
        ];
        let mut legend = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .border_t_1()
            .border_color(theme.border);
        for (index, activity) in legend_states.into_iter().enumerate() {
            legend = legend.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(agent_panel::activity_dot(
                        ("fleet-legend", index),
                        7.0,
                        neutral,
                        activity,
                    ))
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.fg2)
                            .child(activity_label(activity)),
                    ),
            );
        }

        let add_task = div()
            .id("fleet-add-task")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(px(30.))
            .mx(px(8.))
            .my(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg2))
            .child(SharedString::from(i18n::t!("fleet.new_task")))
            .debug_selector(|| "fleet-add-task".to_string())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.open_new_task(window, cx);
                    // Parent (sidebar) mouse-down shifts focus to `control_focus`.
                    // If you don't stop it, the focus you just put on the input field will be taken back by the same click bubble,
                    // Even though the dialog appears, keystroke flows to the sidebar (⌘N does not happen).
                    cx.stop_propagation();
                }),
            );

        let sidebar = div()
            .key_context("FleetControl")
            .track_focus(&self.chrome.control_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.chrome.control_focus, cx)),
            )
            .w(px(self.chrome.explorer_width))
            .h_full()
            .flex_none()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.bg0)
            .border_r_1()
            .border_color(theme.border);
        // Key scroll (PageUp / PageDown·⌃↑ / ⌃↓·Home / End). Focus on sidebar
        // Since it fires only at certain times, do not intercept PageUp in the editor or terminal (do not intercept keymap).
        // `FleetControl` context).
        let sidebar = ui::on_scroll_actions(sidebar, cx, Self::fleet_task_scroll_target);
        sidebar
            .child(self.render_captain_bar(cx))
            .child(self.render_stage_attention(cx))
            .child(body)
            .child(add_task)
            .child(legend)
            .child(self.left_dock_resize_handle(cx))
            .into_any_element()
    }

    /// Key scroll destination (div of `overflow_y_scroll` in Task list).
    fn fleet_task_scroll_target(&self) -> ui::ScrollTarget {
        ui::ScrollTarget::Div(self.chrome.fleet_task_scroll.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O21: worktree (branch that is not `task/`) created outside mycoder will also appear in Fleet, and if you import it, it will become Task.
    /// The integration destination remains the main working tree. worktree erased outside becomes "disappeared" and cleanup.
    #[gpui::test]
    fn external_worktrees_show_up_and_can_be_adopted(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!(
            "mycoder_fleet_external_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        // Use normalized spelling from the beginning. temp_dir of macOS is a link of /var → /private/var,
        // After erasing it outside, worktree can no longer be normalized and will be compared in its original spelling (the rails have been normalized).
        let base = paths::canonicalize(&base).unwrap();
        let main = base.join("repo");
        let external = base.join("orca-made");
        std::fs::create_dir_all(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
        };
        if !git(&main, &["init", "-q", "-b", "main"]).is_ok_and(|output| output.status.success()) {
            return; // Environment without git
        }
        std::fs::write(main.join("a.txt"), "a\n").unwrap();
        git(&main, &["add", "-A"]).unwrap();
        git(&main, &["commit", "-qm", "base"]).unwrap();
        // worktree made outside of mycoder (Orca / Claude Code / by hand). Branches do not start with task/.
        let added = git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature/orca",
                external.to_str().unwrap(),
            ],
        )
        .unwrap();
        assert!(added.status.success(), "{added:?}");
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![main.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.refresh_fleet_worktrees(cx);
        });
        cx.run_until_parked();
        let canonical =
            |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let listed = workspace.read_with(cx, |workspace, _| workspace.external_worktrees());
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(canonical(&listed[0].0), canonical(&external));
        assert_eq!(listed[0].1.as_deref(), Some("feature/orca"));
        assert_eq!(listed[0].2, None, "Not on rails yet");

        // Import (from inside Fleet) → Open on the rail and Task. The integration destination remains the main working tree.
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.chrome.fleet_mode = true;
            workspace.seed_fleet_cells(cx);
            let (path, branch, rail) = listed[0].clone();
            workspace.adopt_worktree(path, branch, rail, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let adopted = workspace
                .project_sessions
                .projects
                .iter()
                .position(|slot| canonical(slot.worktree.root()) == canonical(&external))
                .expect("open to rail");
            // Switching to the imported Task (a reservation to be used when drawing), it appears on stage. Without the tag, the center remained empty.
            // (2026-09-29: "pressing Adopt shows nothing").
            if let Some(pending) = workspace.overlays.pending_project_switch.take() {
                workspace.switch_project(pending, window, cx);
            }
            assert_eq!(
                workspace.project_sessions.active, adopted,
                "adopted Task appears"
            );
            let space = workspace.project_sessions.projects[adopted]
                .task_space
                .id
                .clone();
            assert!(
                workspace.stage_cards().iter().any(
                    |(_, pane)| matches!(pane, FleetPane::Task { space: shown } if shown == &space)
                ),
                "adopted Task appears on the stage"
            );
            assert_eq!(
                workspace.project_sessions.projects[adopted].task_space.kind,
                SpaceKind::Task,
                "a branch without task/ is still a Task"
            );
            assert!(
                workspace.project_sessions.projects[adopted]
                    .task_space
                    .linked
            );
            workspace.switch_project(0, window, cx);
            let key = workspace.fleet_repository_key().expect("repository");
            assert_eq!(
                workspace.integration_slot_for(&key),
                Some(0),
                "integration target is the main worktree"
            );
            let (integration, rows, _) = workspace.fleet_sidebar_rows(cx);
            assert_eq!(integration.map(|(index, ..)| index), Some(0));
            assert!(rows.iter().any(|row| row.project_index == adopted));
            workspace.refresh_fleet_worktrees(cx);
        });
        cx.run_until_parked();
        assert!(
            workspace.read_with(cx, |workspace, _| workspace.external_worktrees().is_empty()),
            "adopted worktree disappears from the external list"
        );

        // Delete it externally → "Vanished" → cleanup.
        let removed = git(
            &main,
            &["worktree", "remove", "--force", external.to_str().unwrap()],
        )
        .unwrap();
        assert!(removed.status.success(), "{removed:?}");
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.forget_fleet_worktrees();
            workspace.refresh_fleet_worktrees(cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let adopted = workspace
                .project_sessions
                .projects
                .iter()
                .position(|slot| canonical(slot.worktree.root()) == canonical(&external))
                .expect("still on the rail");
            assert!(workspace.vanished_worktree(adopted), "deleted externally");
            assert!(!workspace.vanished_worktree(0), "main worktree remains");
            workspace.forget_vanished_task(adopted, window, cx);
            assert_eq!(
                workspace.project_sessions.projects.len(),
                1,
                "removed from the rail by cleanup"
            );
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    /// F1 acceptance: the sidebar shows **only Tasks from the one repository selected on the rail** in three tiers,
    fn task_row(title: &str, branch: &str, asked: Option<&str>, digest: Option<&str>) -> TaskRow {
        TaskRow {
            project_index: 0,
            space: SpaceId(format!("space-{title}")),
            parent: None,
            depth: 0,
            title: SharedString::from(title.to_string()),
            color: gpui::red(),
            branch: Some(SharedString::from(branch.to_string())),
            activity: agent_panel::ThreadActivity::Idle,
            asked: asked.map(|text| SharedString::from(text.to_string())),
            digest: digest.map(|text| SharedString::from(text.to_string())),
            tokens: 0,
            shortstat: None,
            last_input_at_ms: None,
            captain_origin: false,
        }
    }

    /// Parent/child (O21, A07): children are indented one level directly after their parent (siblings keep their current order). Children whose parent is not in the list, and
    /// circular parent/child pairs are shown in the upper tier.
    #[test]
    fn child_tasks_follow_their_parent_one_level_down() {
        let row = |title: &str, parent: Option<&str>| {
            let mut row = task_row(title, "b", None, None);
            row.parent = parent.map(|parent| SpaceId(format!("space-{parent}")));
            row
        };
        let nested = nest_task_rows(vec![
            row("grandchild", Some("child")),
            row("api", None),
            row("orphan", Some("archived")),
            row("child", Some("api")),
            row("sibling", Some("api")),
            row("loop-a", Some("loop-b")),
            row("loop-b", Some("loop-a")),
        ]);
        let shape: Vec<(String, usize)> = nested
            .iter()
            .map(|row| (row.title.to_string(), row.depth))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("api".to_string(), 0),
                ("child".to_string(), 1),
                ("grandchild".to_string(), 2),
                ("sibling".to_string(), 1),
                ("orphan".to_string(), 0),
                ("loop-a".to_string(), 0),
                ("loop-b".to_string(), 1),
            ]
        );
    }

    /// Task ordering (O21): recent = newest request first (items without one last); action-needed = waiting → working → quiet.
    /// Within the same key, keep the rail order.
    #[test]
    fn task_rows_sort_by_recent_or_attention() {
        use agent_panel::ThreadActivity;
        let row = |title: &str, at: Option<i64>, activity: ThreadActivity| {
            let mut row = task_row(title, "b", None, None);
            row.last_input_at_ms = at;
            row.activity = activity;
            row
        };
        let rows = || {
            vec![
                row("a", Some(10), ThreadActivity::Idle),
                row("b", None, ThreadActivity::Blocked),
                row("c", Some(30), ThreadActivity::Working),
                row("d", Some(20), ThreadActivity::Blocked),
            ]
        };
        let titles = |rows: &[TaskRow]| {
            rows.iter()
                .map(|row| row.title.to_string())
                .collect::<Vec<_>>()
        };
        let mut sorted = rows();
        sort_task_rows(&mut sorted, FleetSort::Rail);
        assert_eq!(titles(&sorted), ["a", "b", "c", "d"]);
        sort_task_rows(&mut sorted, FleetSort::Recent);
        assert_eq!(titles(&sorted), ["c", "d", "a", "b"]);
        let mut sorted = rows();
        sort_task_rows(&mut sorted, FleetSort::Attention);
        assert_eq!(titles(&sorted), ["b", "d", "c", "a"]);
        assert_eq!(FleetSort::Attention.next(), FleetSort::Rail);
    }

    /// O21: ⌘-click selects Tasks, ⇧-click selects a range. Place them all on the stage (up to 3) or mark them for the cleanup
    /// screen. The selection is cleared once all operations finish.
    #[gpui::test]
    fn several_tasks_can_be_selected_and_handled_together(cx: &mut gpui::TestAppContext) {
        let base =
            std::env::temp_dir().join(format!("mycoder_fleet_selection_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let folders: Vec<PathBuf> = ["main", "a", "b", "c", "d"]
            .iter()
            .map(|name| base.join(name))
            .collect();
        for folder in &folders {
            std::fs::create_dir_all(folder).expect("I can make it");
        }
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(folders.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            for slot in &mut workspace.project_sessions.projects {
                slot.task_space.repository_id = "repo".to_string();
            }
            for slot in workspace
                .project_sessions
                .projects
                .iter_mut()
                .skip(1)
                .take(4)
            {
                slot.task_space.kind = SpaceKind::Task;
            }
            workspace.switch_project(0, window, cx);
            let ids: Vec<SpaceId> = workspace
                .project_sessions
                .projects
                .iter()
                .map(|slot| slot.task_space.id.clone())
                .collect();
            let order = &ids[1..];

            workspace.toggle_fleet_selection(ids[1].clone(), cx);
            workspace.toggle_fleet_selection(ids[3].clone(), cx);
            assert_eq!(
                workspace.chrome.fleet_selection,
                [ids[1].clone(), ids[3].clone()]
            );
            workspace.toggle_fleet_selection(ids[1].clone(), cx);
            assert_eq!(
                workspace.chrome.fleet_selection,
                [ids[3].clone()],
                "toggles off on a second click"
            );
            // ⇧ selects from the anchor (last pressed row) to the clicked row in the visible order.
            workspace.select_fleet_range(order, ids[4].clone(), cx);
            assert_eq!(workspace.chrome.fleet_selection, ids[1..=4].to_vec());
            // While selected, the sidebar shows bulk operations (verify it renders).
            workspace.render_fleet_sidebar(window, cx);

            workspace.stage_selected_tasks(&ids[1..=4], cx);
            assert_eq!(
                workspace.chrome.stage_pinned,
                ids[1..=3].to_vec(),
                "at most 3 cards on the stage"
            );
            assert_eq!(workspace.chrome.stage_columns, 3);
            assert!(
                workspace.chrome.fleet_selection.is_empty(),
                "clears when done"
            );

            workspace.cleanup_selected_tasks(&[ids[2].clone(), ids[4].clone()], window, cx);
            let marked = workspace.cleanup_selection().expect("cleanup screen opens");
            assert_eq!(
                marked,
                [ids[2].clone(), ids[4].clone()].into_iter().collect(),
                "selected Task is marked"
            );

            // A regular click on an operation clears the selection.
            workspace.toggle_fleet_selection(ids[2].clone(), cx);
            workspace.clear_fleet_selection(cx);
            assert!(workspace.chrome.fleet_selection.is_empty());
            assert!(workspace.chrome.fleet_selection_anchor.is_none());

            // ⌘⌫ / Delete (A26): mark the selected Task, or the frontmost one if nothing is selected. Does not open on the integration target.
            workspace.overlays.cleanup = None;
            workspace.chrome.fleet_mode = true;
            workspace.cleanup_task_action(&CleanupTask, window, cx);
            assert!(
                workspace.cleanup_selection().is_none(),
                "does nothing when the integration target is frontmost"
            );
            workspace.toggle_fleet_selection(ids[1].clone(), cx);
            workspace.toggle_fleet_selection(ids[3].clone(), cx);
            workspace.cleanup_task_action(&CleanupTask, window, cx);
            assert_eq!(
                workspace.cleanup_selection().expect("opens"),
                [ids[1].clone(), ids[3].clone()].into_iter().collect()
            );
            assert!(workspace.chrome.fleet_selection.is_empty());
            workspace.overlays.cleanup = None;
            workspace.switch_project(2, window, cx);
            workspace.cleanup_task_action(&CleanupTask, window, cx);
            assert_eq!(
                workspace.cleanup_selection().expect("opens"),
                [ids[2].clone()].into_iter().collect(),
                "frontmost Task"
            );
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// O21, A07: a Task branched from another Task's branch is its child. The sidebar indents it one level under the parent,
    /// and pause/cleanup apply per child while details show both parent and child. "New Task from this Task…" uses the parent's
    /// branch as the starting point.
    #[gpui::test]
    fn child_tasks_hang_under_the_task_they_were_cut_from(cx: &mut gpui::TestAppContext) {
        let base =
            std::env::temp_dir().join(format!("mycoder_fleet_family_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let folders: Vec<PathBuf> = ["main", "api", "api-tests", "docs"]
            .iter()
            .map(|name| base.join(name))
            .collect();
        for folder in &folders {
            std::fs::create_dir_all(folder).expect("I can make it");
        }
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(folders.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            for slot in &mut workspace.project_sessions.projects {
                slot.task_space.repository_id = "repo".to_string();
            }
            for (index, title) in [(1, "api"), (2, "api tests"), (3, "docs")] {
                let slot = &mut workspace.project_sessions.projects[index];
                slot.task_space.kind = SpaceKind::Task;
                slot.task_space.title = SharedString::from(title);
                slot.branch = Some(format!("task/{}", title.replace(' ', "-")));
            }
            workspace.switch_project(0, window, cx);
            let ids: Vec<SpaceId> = workspace
                .project_sessions
                .projects
                .iter()
                .map(|slot| slot.task_space.id.clone())
                .collect();

            // Resolve the parent from the starting branch name (even with `refs/heads/`; never treat the integration target as a parent).
            assert_eq!(
                workspace.task_for_branch("repo", "task/api"),
                Some(ids[1].clone())
            );
            assert_eq!(
                workspace.task_for_branch("repo", "refs/heads/task/api"),
                Some(ids[1].clone())
            );
            assert_eq!(workspace.task_for_branch("repo", "main"), None);
            assert_eq!(workspace.task_for_branch("other", "task/api"), None);

            workspace.project_sessions.projects[2].task_space.parent = Some(ids[1].clone());
            let (_, rows, _) = workspace.fleet_sidebar_rows(cx);
            let shape: Vec<(String, usize)> = nest_task_rows(rows)
                .iter()
                .map(|row| (row.title.to_string(), row.depth))
                .collect();
            assert_eq!(
                shape,
                vec![
                    ("api".to_string(), 0),
                    ("api tests".to_string(), 1),
                    ("docs".to_string(), 0),
                ]
            );
            // Verify rendering (↳ and indentation).
            workspace.render_fleet_sidebar(window, cx);
            assert_eq!(workspace.task_descendants(&ids[1]), vec![ids[2].clone()]);
            assert!(workspace.task_descendants(&ids[3]).is_empty());

            let value_of = |rows: &[super::super::task_details::DetailRow], key: &str| {
                rows.iter()
                    .find(|row| row.label == i18n::t!(key))
                    .map(|row| row.value.clone())
            };
            let parent_rows = workspace.task_detail_rows(1, cx).expect("details");
            assert_eq!(
                value_of(&parent_rows, "fleet.details_children").as_deref(),
                Some("1\u{ff08}api tests\u{ff09}")
            );
            assert_eq!(value_of(&parent_rows, "fleet.details_parent"), None);
            let child_rows = workspace.task_detail_rows(2, cx).expect("details");
            assert_eq!(
                value_of(&child_rows, "fleet.details_parent").as_deref(),
                Some("api")
            );

            // Cleanup marks each child separately (same entry as "Clean up child Tasks…" in the ⋯ menu).
            let mut family = vec![ids[1].clone()];
            family.extend(workspace.task_descendants(&ids[1]));
            workspace.cleanup_selected_tasks(&family, window, cx);
            assert_eq!(
                workspace.cleanup_selection().expect("cleanup screen opens"),
                [ids[1].clone(), ids[2].clone()].into_iter().collect()
            );

            // "New Task from this Task…": switch to that Task and open details with the starting point filled in.
            workspace.open_new_task_from(1, window, cx);
            assert_eq!(workspace.project_sessions.active, 1);
            assert_eq!(
                workspace.new_task_base(cx),
                Some(("task/api".to_string(), true))
            );
        });
        std::fs::remove_dir_all(&base).ok();
    }

    /// Task filtering (O21): every query word must appear in the name, branch, request, or current activity.
    #[test]
    fn task_rows_are_filtered_by_every_word() {
        let row = task_row(
            "login fix",
            "task/login-fix",
            Some("Fix expired OAuth token"),
            Some("Running tests"),
        );
        assert!(task_row_matches(&row, ""), "no query matches everything");
        assert!(task_row_matches(&row, "   "));
        assert!(task_row_matches(&row, "login"));
        assert!(task_row_matches(&row, "LOGIN-FIX"), "case insensitive");
        assert!(
            task_row_matches(&row, "oauth tests"),
            "words may be in different fields"
        );
        assert!(
            !task_row_matches(&row, "oauth payment"),
            "all words are required"
        );
    }

    /// Captain tokens (FLEET §5.6): the Captain bar shows only the Captain thread's tokens (not the integration target's
    /// regular conversations), are not included in Task rows, and count once in the status bar Σ. Nothing is shown when no Captain is appointed or
    /// the Captain thread does not exist yet.
    #[gpui::test]
    fn the_captain_bar_counts_the_captain_tokens_once(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!(
            "mycoder_fleet_captain_tokens_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // main = integration target / task = that Task.
        let roots: Vec<PathBuf> = ["main", "task"]
            .iter()
            .map(|name| base.join(name))
            .collect();
        for root in &roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(roots.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            let key = "repo-main".to_string();
            workspace.project_sessions.projects[0]
                .task_space
                .repository_id = key.clone();
            let task = &mut workspace.project_sessions.projects[1];
            task.task_space.kind = SpaceKind::Task;
            task.task_space.repository_id = key;
            task.task_space.title = SharedString::from("rope");
            workspace.switch_project(0, window, cx);
            assert_eq!(workspace.captain_tokens(cx), None, "nothing when unappointed");

            settings::set_user_value(cx, "captain_agent", serde_json::json!("Claude Code"))
                .expect("can appoint");
            assert_eq!(
                workspace.captain_tokens(cx),
                None,
                "Captain thread does not exist yet"
            );

            let (captain_panel, captain) = workspace
                .ensure_captain_thread(0, cx)
                .expect("can prepare Captain thread");
            assert_eq!(
                workspace.captain_tokens(cx),
                Some(0),
                "no tokens yet (bar is —)"
            );

            // Integration target regular conversation 5k, Captain 3k, Task conversation 8k.
            captain_panel.update(cx, |panel, cx| {
                panel.debug_set_thread_tokens(0, 5_000, 200_000, cx);
                panel.debug_set_thread_tokens(captain, 3_000, 200_000, cx);
            });
            workspace.project_sessions.sessions[1]
                .agent_panel
                .update(cx, |panel, cx| {
                    panel.debug_set_thread_tokens(0, 8_000, 200_000, cx)
                });
            assert_ne!(captain, 0, "Captain is a separate thread from the integration target's conversation");
            assert_eq!(
                workspace.captain_tokens(cx),
                Some(3_000),
                "only Captain's tokens (not the integration target's conversation)"
            );
            let (_, rows, _) = workspace.fleet_sidebar_rows(cx);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].tokens, 8_000, "Captain is not included in Task rows");
            assert_eq!(
                workspace.fleet_tokens_total(cx),
                11_000,
                "status bar Σ = Task rows + Captain (counted once, not the integration target's conversation)"
            );
        });
        if let Err(error) = std::fs::remove_dir_all(&base) {
            eprintln!("Can't delete temporary directory: {error}");
        }
    }

    /// Switching rails replaces the whole fleet. The integration target is kept as a separate row, not mixed with Tasks.
    #[gpui::test]
    fn task_rows_are_scoped_to_the_selected_repository(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!(
            "mycoder_fleet_sidebar_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // a = integration target / a1..a3 = its worktrees (Tasks) / b = another repository.
        let roots: Vec<PathBuf> = ["a", "a1", "a2", "a3", "b"]
            .iter()
            .map(|name| base.join(name))
            .collect();
        for root in &roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(roots.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            // Make a1..a3 Tasks of a (the fleet is grouped by repository_id).
            let key = "repo-a".to_string();
            workspace.project_sessions.projects[0]
                .task_space
                .repository_id = key.clone();
            for (index, slot) in workspace
                .project_sessions
                .projects
                .iter_mut()
                .enumerate()
                .skip(1)
                .take(3)
            {
                slot.task_space.kind = SpaceKind::Task;
                slot.task_space.repository_id = key.clone();
                slot.task_space.title = SharedString::from(format!("task{index}"));
                slot.branch = Some(format!("task/{index}"));
                slot.task_space.result_summary =
                    Some(SharedString::from(format!("current activity {index}")));
            }
            // b also has its own integration target (a different key). Its Tasks must not appear in a's list.
            workspace.project_sessions.projects[4]
                .task_space
                .repository_id = "repo-b".to_string();

            workspace.switch_project(0, window, cx); // rail = a
            let (integration, rows, _) = workspace.fleet_sidebar_rows(cx);
            let (integration_index, ..) = integration.expect("integration row appears");
            assert_eq!(
                integration_index, 0,
                "integration target is not mixed with Task rows"
            );
            assert_eq!(rows.len(), 3, "only this repository's Tasks, 3 rows");
            for (offset, row) in rows.iter().enumerate() {
                let index = offset + 1;
                assert_eq!(row.title.as_ref(), format!("task{index}"));
                assert_eq!(
                    row.digest.as_deref(),
                    Some(format!("current activity {index}").as_str()),
                    "third tier = current activity / outcome"
                );
            }

            // Archived items disappear (existing rule).
            workspace.project_sessions.projects[3].task_space.phase = TaskPhase::Archived;
            assert_eq!(workspace.fleet_sidebar_rows(cx).1.len(), 2);

            // Switching rails replaces the fleet (b has no Tasks, so 0 rows + the integration target).
            workspace.switch_project(4, window, cx);
            let (integration, rows, _) = workspace.fleet_sidebar_rows(cx);
            assert_eq!(integration.map(|(index, ..)| index), Some(4));
            assert!(
                rows.is_empty(),
                "other repositories' Tasks are not mixed in"
            );

            // Typing in the filter field updates the query and filters rows (O21).
            workspace.switch_project(0, window, cx);
            workspace
                .chrome
                .fleet_filter
                .update(cx, |filter, cx| filter.set_plain_text("task/2", cx));
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert_eq!(workspace.chrome.fleet_filter_query, "task/2");
            let (_, rows, _) = workspace.fleet_sidebar_rows(cx);
            let shown: Vec<String> = rows
                .iter()
                .filter(|row| task_row_matches(row, &workspace.chrome.fleet_filter_query))
                .map(|row| row.title.to_string())
                .collect();
            assert_eq!(shown, ["task2"]);
        });
    }
}
