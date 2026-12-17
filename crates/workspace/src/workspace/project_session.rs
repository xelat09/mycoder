use crate::workspace::*;

/// Max bytes to read per git update when counting untracked-file lines (for `+N −M`). Excess counts as 0 lines.
const UNTRACKED_COUNT_BYTES: u64 = 4 * 1024 * 1024;

/// Rail project metadata and the file list needed for deferred restoration.
pub(crate) struct ProjectSlot {
    pub(crate) worktree: Rc<Worktree>,
    /// Fleet refers to this stable ID / lifecycle; do not use the rail index as identity.
    pub(crate) task_space: TaskSpace,
    pub(crate) name: SharedString,
    /// Current branch cache so git processes/RPCs are not started during painting.
    pub(crate) branch: Option<String>,
    pub(crate) color: Hsla,
    /// `color` from `.mycoder/settings.json` (None = unspecified). Highest color priority, before the DB color.
    pub(crate) identity_color: Option<Hsla>,
    pub(crate) explorer: ExplorerProject,
    /// Files of tabs open in this project (left to right, M10 multiple tabs).
    /// Synced from the active session's `EditorArea.tabs` via [`Workspace::sync_active_slot`].
    pub(crate) open_files: Vec<PathBuf>,
    pub(crate) active_file: usize,
    /// Pinned tab files (O26). Placed at the front of `open_files`. Synced by `sync_active_slot`.
    pub(crate) pinned_files: Vec<PathBuf>,
    /// Emoji icon from `.mycoder/settings.json` (None = initial monogram).
    pub(crate) icon: Option<SharedString>,
    /// Image icon (`icon` image path in settings or the conventional `.mycoder/icon.png`). Preferred over emoji.
    pub(crate) icon_image: Option<PathBuf>,
    /// Branch name for a linked worktree. `None` for normal/main slots.
    pub(crate) worktree_branch: Option<String>,
}

impl ProjectSlot {
    /// Key binding the desk (working surface) and fleet together. When `repository_id` is empty (before git fetch),
    /// use a SpaceId (unique per slot) instead. Comparing while empty would make **different repositories share the same key**.
    /// same key.**
    pub(crate) fn repository_key(&self) -> &str {
        if self.task_space.repository_id.is_empty() {
            self.task_space.id.0.as_str()
        } else {
            self.task_space.repository_id.as_str()
        }
    }

    pub(crate) fn refresh(&mut self) {
        self.explorer.refresh(&self.worktree);
    }

    /// Explorer's Render reads only this cache and makes no FS/RPC calls.
    pub(crate) fn listed_dir(&self, dir: &Path) -> Vec<project::Entry> {
        self.explorer.listed_dir(dir)
    }
}

/// One row of the "＋" unified open ([`PickerMode::OpenLauncher`]) → action on commit.
/// id is the index into [`ProjectSession::picker_open_rows`]. Fixed actions plus recent local projects.
#[derive(Clone)]
pub(crate) enum OpenRow {
    /// Open a folder (native directory dialog → add to current rail).
    OpenFolder,
    /// Open a file (native file dialog → open in a tab).
    OpenFile,
    /// Recent local project (open this path in the current rail).
    RecentLocal(PathBuf),
}

/// Long-lived UI/controller group for one project. Entities and processes are kept even while inactive.
pub struct ProjectSession {
    pub(crate) editor_area: EditorArea,
    /// Permanent Agents tab. Kept out of `self.tabs` and painted alone at the head of the tab row, so it is naturally
    /// excluded from all close, reorder and persistence operations.
    pub(crate) agent_tab: EditorTab,
    pub(crate) agent_panel: Entity<AgentPanel>,
    /// First is the initial ACP, followed by independent ACPs added in Fleet. agent_panel is the current target.
    pub(crate) fleet_agents: Vec<Entity<AgentPanel>>,
    pub(crate) explorer: Entity<Explorer>,
    pub(crate) search_panel: Option<Entity<SearchPanel>>,
    pub(crate) repository: RepositoryController,
    pub(crate) git_panel: Entity<GitPanel>,
    /// Change review (the same surface in the editor tab and Fleet's "Changes" tab; absent in Chat).
    /// Does not hit git until shown (`Workspace::activate_review`).
    pub(crate) review: Option<Entity<ReviewView>>,
    pub(crate) terminal_dock: Entity<TerminalDock>,
    /// Dedicated to Fleet's Tests surface. Do not paint the same Entity as a normal Terminal in two places.
    pub(crate) tests_dock: Entity<TerminalDock>,
    /// Single source of truth for selection: one value says whether Agents or file tabs occupy the main pane.
    /// `agent_active` and `active_tab` are derived from it.
    pub(crate) selected_surface: SurfaceSelection,
    pub(crate) agent_active: bool,
    /// ⌘O worktree rows (indexed by id − 1000): (worktree path, rail slot the row belongs to).
    pub(crate) picker_worktree_rows: Vec<(PathBuf, usize)>,
    /// Row data for the "＋" unified open (id → action). See [`OpenRow`].
    pub(crate) picker_open_rows: Vec<OpenRow>,
    pub(crate) todo_panel: Entity<TodoPanel>,
    pub(crate) pending_open_history: bool,
    pub(crate) agent_touched: HashMap<PathBuf, Hsla>,
    pub(crate) waiting_thread: Option<(SharedString, Hsla)>,
    pub(crate) _watch: Option<project::Watch>,
    pub(crate) _watch_pump: Option<gpui::Task<()>>,
}

impl ProjectSession {
    /// Carries state and action target together. Thread indices are unique only within the panel.
    pub(crate) fn agent_statuses(
        &self,
        cx: &App,
    ) -> Vec<(Entity<AgentPanel>, usize, agent_panel::AgentStatus)> {
        self.fleet_agents
            .iter()
            .flat_map(|panel| {
                panel
                    .read(cx)
                    .statuses()
                    .into_iter()
                    .enumerate()
                    .map(|(thread, status)| (panel.clone(), thread, status))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

/// Private owner that keeps rail metadata and long-lived sessions at the same index.
pub(crate) struct ProjectSessions {
    pub(crate) projects: Vec<ProjectSlot>,
    pub(crate) active: usize,
    pub(crate) sessions: Vec<ProjectSession>,
    /// Session in Chat mode (`docs/CHAT.md`). Since it belongs to no project, it is not mixed into `projects` / `sessions`
    /// (which share indices with rail slots). `None` until Chat is first opened.
    pub(crate) chat: Option<ProjectSession>,
    /// Whether Chat is being viewed. While `true`, `Deref` returns `chat`, so existing code that targets the "active session"
    /// (tabs, preview, opening files) works in Chat unchanged.
    pub(crate) chat_active: bool,
}

impl ProjectSessions {
    /// Project slot. **`None` during Chat** — do not write Chat tab order or selection back to the project slot
    /// (`active` is kept as "which project to return to").
    pub(crate) fn slot_mut(&mut self, index: usize) -> Option<&mut ProjectSlot> {
        if self.chat_active {
            return None;
        }
        self.projects.get_mut(index)
    }
}

impl RepositoryController {
    /// `+N −M` from base (`task_files` total). `None` when there is no diff or it has not been fetched (not displayed).
    pub(crate) fn shortstat(&self) -> Option<(usize, usize)> {
        let added: usize = self.task_files.iter().map(|file| file.added).sum();
        let deleted: usize = self.task_files.iter().map(|file| file.deleted).sum();
        (added + deleted > 0).then_some((added, deleted))
    }
}

pub(crate) struct RepositoryController {
    pub(crate) status: HashMap<PathBuf, StatusKind>,
    pub(crate) refresh_generation: u32,
    /// Files changed from a Task's base (or HEAD) to the worktree (committed + uncommitted + untracked).
    /// Fetched on the same background pass as git updates (never call git during render). Truth for both the "Changes" pane and `+N −M`.
    pub(crate) task_files: Vec<project::DiffFile>,
}

impl Deref for ProjectSessions {
    type Target = ProjectSession;

    fn deref(&self) -> &Self::Target {
        match &self.chat {
            Some(chat) if self.chat_active => chat,
            _ => &self.sessions[self.active],
        }
    }
}

impl DerefMut for ProjectSessions {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut self.chat {
            Some(chat) if self.chat_active => chat,
            _ => &mut self.sessions[self.active],
        }
    }
}

impl Workspace {
    pub(crate) fn create_project_session(
        slot: Option<&ProjectSlot>,
        theme: Theme,
        explorer_view: ExplorerView,
        storage: Option<storage::Storage>,
        cx: &mut Context<Self>,
    ) -> ProjectSession {
        let task_panel = slot.is_some_and(|slot| !slot.task_space.is_integration());
        let agent_panel = if task_panel {
            cx.new(|cx| AgentPanel::new_task(theme.clone(), cx))
        } else {
            cx.new(|cx| AgentPanel::new(theme.clone(), cx))
        };
        if let Some(storage) = storage {
            if let Some(slot) = slot {
                let scope = slot.task_space.id.0.clone();
                let legacy = slot.name.to_string();
                agent_panel.update(cx, |panel, cx| {
                    panel.set_storage_for_scope(storage, scope, &legacy, cx)
                });
            } else {
                agent_panel.update(cx, |panel, cx| panel.set_storage(storage, cx));
            }
        }
        let accent = slot
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let terminal_launch = Self::terminal_launch_for(slot);
        let terminal_dock =
            cx.new(|_| TerminalDock::new(terminal_launch, theme.clone()).with_accent(accent));
        let tests_dock = cx.new(|_| {
            TerminalDock::new(Self::terminal_launch_for(slot), theme.clone()).with_accent(accent)
        });
        let explorer = cx.new(|_| Explorer::new(explorer_view));
        let git_panel = Self::new_git_panel(&theme, accent, cx);
        let todo_panel = cx.new(|_| TodoPanel::new(theme.clone(), accent));
        let review = slot.map(|_| {
            let review = cx.new(|cx| ReviewView::new(theme.clone(), cx));
            PanelRegistry::bind_review(&review, cx);
            review
        });
        PanelRegistry::bind_session(
            &agent_panel,
            &explorer,
            &git_panel,
            &terminal_dock,
            &tests_dock,
            &todo_panel,
            cx,
        );
        ProjectSession {
            editor_area: EditorArea::new(),
            agent_tab: EditorTab::agent(agent_panel.clone()),
            fleet_agents: vec![agent_panel.clone()],
            agent_panel,
            explorer,
            search_panel: None,
            repository: RepositoryController {
                status: HashMap::new(),
                refresh_generation: 0,
                task_files: Vec::new(),
            },
            git_panel,
            review,
            terminal_dock,
            tests_dock,
            selected_surface: SurfaceSelection::Agent,
            agent_active: true,
            picker_worktree_rows: Vec::new(),
            picker_open_rows: Vec::new(),
            todo_panel,
            pending_open_history: false,
            agent_touched: HashMap::new(),
            waiting_thread: None,
            _watch: None,
            _watch_pump: None,
        }
    }

    /// Session in Chat mode. Its contents are the same bundle as a project session (editor area, panels), but it has no
    /// slot (`ProjectSlot`) and AgentPanel is in Chat mode (`AgentPanel::new_chat`).
    /// No file watcher is attached — files touched by Chat are known from events as "written by the agent".
    pub(crate) fn create_chat_session(
        theme: Theme,
        storage: Option<storage::Storage>,
        cx: &mut Context<Self>,
    ) -> ProjectSession {
        let mut session =
            Self::create_project_session(None, theme.clone(), ExplorerView::Tree, None, cx);
        let agent_panel = cx.new(|cx| AgentPanel::new_chat(theme, cx));
        if let Some(storage) = storage {
            agent_panel.update(cx, |panel, cx| panel.set_storage_for_chat(storage, cx));
        }
        cx.subscribe(&agent_panel, Workspace::on_panel_event)
            .detach();
        session.fleet_agents = vec![agent_panel.clone()];
        // Also swap the permanent Agents tab to the Chat panel (do not keep the original session's).
        session.agent_tab = EditorTab::agent(agent_panel.clone());
        session.agent_panel = agent_panel;
        session
    }

    /// Assemble a workspace from project roots. Skip roots that cannot be opened.
    pub fn new(
        roots: Vec<PathBuf>,
        theme: Theme,
        window_persistence: Option<WindowPersistence>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_sources(
            roots.into_iter().map(ProjectSource::local).collect(),
            theme,
            window_persistence,
            cx,
        )
    }

    /// Assemble a workspace while keeping hosts and roots.
    pub fn new_sources(
        sources: Vec<ProjectSource>,
        theme: Theme,
        window_persistence: Option<WindowPersistence>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_sources_with_active(sources, 0, theme, window_persistence, cx)
    }

    /// Overlay the DB TaskSpace ledger onto currently open worktrees by stable ID.
    /// Does not depend on rail order, active index or whether cells are shown. Unregistered worktrees are added to the ledger here.
    pub(crate) fn restore_task_spaces(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        cx.spawn(async move |workspace, cx| {
            let storage_for_load = storage.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let records = storage_for_load.load_task_spaces();
                    // News backfill (P2): 60 most recent events, newest first (read off the paint thread).
                    let events = storage_for_load
                        .load_recent_task_events(60)
                        .unwrap_or_default();
                    records.map(|records| (records, events))
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                let (records, events) = match loaded {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        eprintln!("Could not restore the TaskSpace ledger: {error:#}");
                        return;
                    }
                };
                let by_id: HashMap<_, _> = records
                    .into_iter()
                    .map(|record| (record.id.clone(), record))
                    .collect();
                let mut to_persist = Vec::new();
                for slot in &mut workspace.project_sessions.projects {
                    if let Some(record) = by_id.get(slot.task_space.id.as_str()) {
                        if slot.task_space.overlay_stored(record) {
                            // The ledger's repository_id is stale. Rewrite it from git (so it stays correct on next launch).
                            to_persist.push(slot.task_space.to_record(slot));
                        }
                    } else {
                        to_persist.push(slot.task_space.to_record(slot));
                    }
                }
                if !to_persist.is_empty() {
                    let storage = storage.clone();
                    cx.background_executor()
                        .spawn(async move {
                            for record in to_persist {
                                if let Err(error) = storage.upsert_task_space(&record) {
                                    eprintln!("Could not persist TaskSpace: {error:#}");
                                }
                            }
                        })
                        .detach();
                }
                // News backfill (P2): do not touch existing live rows (only fill just after a restart).
                // Ownership color comes from an open slot; closed Tasks are neutral (color = identification: do not invent colors for unknowns).
                if workspace.notifications.news.is_empty() {
                    let neutral = workspace.theme.fg2;
                    let color_by_id: HashMap<String, Hsla> = workspace
                        .project_sessions
                        .projects
                        .iter()
                        .map(|slot| (slot.task_space.id.as_str().to_string(), slot.color))
                        .collect();
                    let mut backfill = Vec::new();
                    for event in &events {
                        let Some(record) = by_id.get(&event.task_id) else {
                            continue;
                        };
                        let payload: serde_json::Value =
                            serde_json::from_str(&event.payload).unwrap_or_default();
                        let digest = payload
                            .get("digest")
                            .and_then(serde_json::Value::as_str)
                            .or_else(|| payload.get("summary").and_then(serde_json::Value::as_str));
                        let (kind, text) = match event.kind.as_str() {
                            "phase_changed" => {
                                let phase = payload
                                    .get("phase")
                                    .and_then(serde_json::Value::as_str)
                                    .and_then(TaskPhase::from_str)
                                    .unwrap_or(record.phase);
                                Self::news_text_for_phase(phase, digest)
                            }
                            "task_created" => {
                                (NewsKind::PhaseChange, SharedString::from("→ planned"))
                            }
                            _ => continue,
                        };
                        backfill.push(NewsItem {
                            at_ms: event.created_at,
                            color: color_by_id.get(&event.task_id).copied().unwrap_or(neutral),
                            title: SharedString::from(record.title.clone()),
                            text,
                            kind,
                            space: Some(SpaceId(event.task_id.clone())),
                        });
                    }
                    workspace.notifications.news = backfill; // already newest first (id DESC)
                }
                // Do not keep old index-based cells seeded before restoration.
                if workspace.chrome.fleet_mode {
                    workspace.seed_fleet_cells(cx);
                }
                // Captain: restore unadjudicated proposals and ⚑ ownership badges, and fire once if there are unread items (FLEET §5.3 / §5.5).
                workspace.restore_captain_proposals(cx);
                workspace.resume_captains(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn persist_task_space(&self, session_index: usize, cx: &mut Context<Self>) {
        let (Some(storage), Some(slot)) = (
            self.persistence.storage.clone(),
            self.project_sessions.projects.get(session_index),
        ) else {
            return;
        };
        let record = slot.task_space.to_record(slot);
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = storage.upsert_task_space(&record) {
                    eprintln!("Could not persist TaskSpace: {error:#}");
                }
            })
            .detach();
    }

    /// Write a newly created Task to the ledger. **Always write the parent (or remove it)** (O21, A07): a Task's id comes from
    /// its worktree location, so recreating a finished Task in the same folder leaves the old parent-child rows behind and
    /// an unrelated new Task appears under the previous parent (upsert writes `Some` only, for writers that do not know the parent).
    pub(crate) fn persist_new_task_space(&self, session_index: usize, cx: &mut Context<Self>) {
        let (Some(storage), Some(slot)) = (
            self.persistence.storage.clone(),
            self.project_sessions.projects.get(session_index),
        ) else {
            return;
        };
        let record = slot.task_space.to_record(slot);
        cx.background_executor()
            .spawn(async move {
                let written = storage
                    .upsert_task_space(&record)
                    .and_then(|()| storage.set_task_parent(&record.id, record.parent.as_deref()));
                if let Err(error) = written {
                    eprintln!("Could not persist TaskSpace: {error:#}");
                }
            })
            .detach();
    }

    /// Advance Task lifecycle and the event log together. This is a separate axis from agent runtime state, but
    /// the entry point that maps definitive permission-wait / turn-end events into lifecycle is collected here.
    /// `digest` = transition snapshot (Tier 1, P1). Stored in task_events payload so it survives restart.
    pub(crate) fn transition_task_space(
        &mut self,
        session_index: usize,
        phase: TaskPhase,
        reason: &str,
        digest: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(record) = self.apply_task_transition(session_index, phase, digest, cx) else {
            return;
        };
        let Some(slot) = self.project_sessions.projects.get(session_index) else {
            return;
        };
        let root = slot.worktree.root().to_path_buf();
        if phase == TaskPhase::Archived {
            // Captain proposal rows (request withheld due to prep failure, or interrupted) close when the Task finishes (R09).
            let space = slot.task_space.id.clone();
            self.close_proposal_rows_for_task(&space, &root, cx);
        }
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        let payload = Self::transition_payload(phase, reason, digest, &record.head_oid);
        cx.background_executor()
            .spawn(async move { storage.commit_task_transition(&record, &payload) })
            .detach();
    }

    /// Reflect transitions on screen (phase, HEAD if local, news, supervisor bar, Dock badge, integrated wake).
    /// Writing to the ledger is the caller's job ([`Self::transition_task_space`] or the transaction registering a Captain proposal
    /// row, R09). Return the snapshot to write to the ledger. `None` for an integration target or out-of-scope.
    pub(crate) fn apply_task_transition(
        &mut self,
        session_index: usize,
        phase: TaskPhase,
        digest: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<storage::TaskSpaceRecord> {
        let slot = self.project_sessions.projects.get_mut(session_index)?;
        if slot.task_space.is_integration() {
            return None;
        }
        slot.task_space.phase = phase;
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        // HEAD comes from `git rev-parse` (local, so a synchronous read is fine).
        slot.task_space.head_oid = project::git_head_oid_on(host.as_ref(), &root);
        let record = slot.task_space.to_record(slot);
        let news_color = slot.color;
        let news_title = slot.task_space.title.clone();
        let news_space = slot.task_space.id.clone();
        // News = mirror of task_events (P2). Push a row in the same place as the transition written to the ledger.
        let (news_kind, news_text) = Self::news_text_for_phase(phase, digest);
        self.push_news(
            news_kind,
            news_color,
            news_title,
            news_text,
            Some(news_space),
        );
        // Supervisor bar's ✳ wrap-up is debounced from transitions that affect the queue (P4).
        self.schedule_control_summary(cx);
        // Dock's needs-attention badge (counts failed Tasks too, O12). Read Workspace, so do this after leaving update.
        cx.defer(super::dock_badge::refresh_dock_badge);
        if phase == TaskPhase::Integrated {
            self.wake_captain(session_index, cx);
        }
        cx.notify();
        Some(record)
    }

    /// Transition payload for task_events (GUI-originated).
    pub(crate) fn transition_payload(
        phase: TaskPhase,
        reason: &str,
        digest: Option<&str>,
        head_oid: &Option<String>,
    ) -> String {
        serde_json::json!({
            "phase": phase.as_str(),
            "source": "gui",
            "reason": reason,
            "digest": digest,
            "head_oid": head_oid,
        })
        .to_string()
    }

    /// `window_persistence`: this window's DB handle and window ID (passed by main / new-window paths). If None, open the DB
    /// ourselves (MYCODER_DB / default path) and do not write window sessions (tests, screenshots).
    pub fn new_sources_with_active(
        sources: Vec<ProjectSource>,
        active: usize,
        theme: Theme,
        window_persistence: Option<WindowPersistence>,
        cx: &mut Context<Self>,
    ) -> Self {
        // `theme` is the theme before overrides. Parts inside the window get the theme with overrides applied.
        let theme_base = theme;
        let mut theme = theme_base.clone();
        settings::apply_theme_overrides(&mut theme, cx);
        let mut projects = Vec::new();
        // `projects[i]` maps to which index of `sources`. Unopened sources are skipped, so without this mapping the restored
        // tab rows (passed in source order) shift by one and land in the neighboring project — tabs that should be closed come
        // back in another project (2026-09-10).
        let mut source_map: Vec<usize> = Vec::new();
        for (source_index, source) in sources.into_iter().enumerate() {
            let (host, root, restored) = source.into_parts_with_trust();
            // Restoration is a "reunion", so do not re-verify identity.
            let opened = if restored {
                Ok(Worktree::trusted(host, root.clone()))
            } else {
                Worktree::with_host(host, &root)
            };
            match opened {
                Ok(worktree) => {
                    let index = projects.len();
                    // Apply `.mycoder/settings.json` color (#hex) / icon (emoji) (M12-11).
                    let identity = read_project_identity(worktree.root());
                    let mut slot = ProjectSlot {
                        task_space: TaskSpace::for_worktree(&worktree, None),
                        name: worktree.name().into(),
                        branch: None,
                        // Tentative color. If storage exists, resolve_project_colors below finalizes it with the DB color.
                        color: identity.color.unwrap_or_else(|| project_color(index)),
                        identity_color: identity.color,
                        worktree: Rc::new(worktree),
                        explorer: ExplorerProject::default(),
                        open_files: Vec::new(),
                        active_file: 0,
                        pinned_files: Vec::new(),
                        icon: identity.icon,
                        icon_image: identity.icon_image,
                        worktree_branch: None,
                    };
                    slot.refresh();
                    source_map.push(source_index);
                    projects.push(slot);
                }
                Err(error) => eprintln!("Could not open project (skipping): {error:#}"),
            }
        }
        // Local persistence DB (hot exit, window sessions, project colors). Share the one passed from main and
        // open our own if absent (path overridden by MYCODER_DB; startup continues even if opening fails).
        let (storage_handle, window_id) = match window_persistence {
            Some(WindowPersistence { storage, window_id }) => (storage, window_id),
            None => (crate::persistence::open_default_storage(), None),
        };
        // Finalize project colors with `.mycoder` > DB > unused palette and bake them into the DB. Sessions (TodoPanel etc.
        // accents) are built from slot.color, so do this first.
        if let Some(storage) = &storage_handle {
            resolve_project_colors(&mut projects, storage);
        }
        // Development: MYCODER_EXPLORER_UP=1 screenshots the first project from directly above the root (neighboring repos).
        if std::env::var_os("MYCODER_EXPLORER_UP").is_some() {
            if let Some(slot) = projects.first_mut() {
                slot.explorer.current_dir = slot.worktree.root().parent().map(Path::to_path_buf);
            }
        }
        // Compute development hook values before `projects` is moved.
        let mut explorer_context_menu = std::env::var_os("MYCODER_CONTEXT_MENU").and_then(|_| {
            projects.first().map(|slot| ExplorerContextMenu {
                path: slot.worktree.root().to_path_buf(),
                is_dir: true,
                background: false,
                position: point(px(120.0), px(210.0)),
            })
        });
        // Development: MYCODER_SEARCH_PANEL=1 screenshots with a cross-project search for "fn" open in the results panel.
        let mut search_probe = std::env::var_os("MYCODER_SEARCH_PANEL").and_then(|_| {
            projects.first().map(|slot| {
                let results = search::SearchQuery::new("fn", false, false)
                    .map(|query| {
                        query.search_project_on(
                            slot.worktree.host().as_ref(),
                            slot.worktree.root(),
                            5_000,
                            300,
                        )
                    })
                    .unwrap_or_default();
                results
            })
        });
        // `active` is also passed in source terms. Compact away skipped entries and map to project terms
        // (if the active itself failed to open, fall back to the nearest surviving one before it).
        let active = source_map
            .iter()
            .position(|index| *index == active)
            .or_else(|| source_map.iter().rposition(|index| *index < active))
            .unwrap_or(0)
            .min(projects.len().saturating_sub(1));
        let focus_handle = cx.focus_handle();
        let explorer_view = match std::env::var("MYCODER_EXPLORER_VIEW").as_deref() {
            Ok("icons") => ExplorerView::Icons,
            Ok("columns") => ExplorerView::Columns,
            _ => ExplorerView::Tree,
        };
        let mut sessions = Vec::with_capacity(projects.len().max(1));
        for index in 0..projects.len().max(1) {
            let task_panel = projects
                .get(index)
                .is_some_and(|slot| !slot.task_space.is_integration());
            let agent_panel = if task_panel {
                cx.new(|cx| AgentPanel::new_task(theme.clone(), cx))
            } else {
                cx.new(|cx| AgentPanel::new(theme.clone(), cx))
            };
            let accent = projects
                .get(index)
                .map(|slot| slot.color)
                .unwrap_or_else(|| project_color(0));
            let terminal_launch = Self::terminal_launch_for(projects.get(index));
            let terminal_dock =
                cx.new(|_| TerminalDock::new(terminal_launch, theme.clone()).with_accent(accent));
            let tests_dock = cx.new(|_| {
                TerminalDock::new(
                    Self::terminal_launch_for(projects.get(index)),
                    theme.clone(),
                )
                .with_accent(accent)
            });
            let explorer = cx.new(|_| Explorer::new(explorer_view));
            let git_panel = Self::new_git_panel(&theme, accent, cx);
            let todo_panel = cx.new(|_| TodoPanel::new(theme.clone(), accent));
            PanelRegistry::bind_session(
                &agent_panel,
                &explorer,
                &git_panel,
                &terminal_dock,
                &tests_dock,
                &todo_panel,
                cx,
            );
            if index == active {
                if let Some(menu) = explorer_context_menu.take() {
                    explorer.update(cx, |explorer, cx| explorer.show_context_menu(menu, cx));
                }
            }
            let search_panel = if index == active {
                search_probe.take().and_then(|results| {
                    let slot = projects.get(index)?;
                    let panel = cx.new(|cx| {
                        SearchPanel::with_results(
                            slot.worktree.host().clone(),
                            slot.worktree.root().to_path_buf(),
                            "fn".to_string(),
                            results,
                            theme.clone(),
                            slot.color,
                            focus_handle.clone(),
                            cx,
                        )
                    });
                    PanelRegistry::bind_search(&panel, cx);
                    Some(panel)
                })
            } else {
                None
            };
            let review = cx.new(|cx| ReviewView::new(theme.clone(), cx));
            PanelRegistry::bind_review(&review, cx);
            sessions.push(ProjectSession {
                editor_area: EditorArea::new(),
                agent_tab: EditorTab::agent(agent_panel.clone()),
                fleet_agents: vec![agent_panel.clone()],
                agent_panel,
                explorer,
                search_panel,
                repository: RepositoryController {
                    status: HashMap::new(),
                    refresh_generation: 0,
                    task_files: Vec::new(),
                },
                git_panel,
                review: Some(review),
                terminal_dock,
                tests_dock,
                selected_surface: SurfaceSelection::Agent,
                agent_active: true,
                picker_worktree_rows: Vec::new(),
                picker_open_rows: Vec::new(),
                todo_panel,
                pending_open_history: false,
                agent_touched: HashMap::new(),
                waiting_thread: None,
                _watch: None,
                _watch_pump: None,
            });
        }
        let accent = projects
            .get(active)
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let settings_view = cx.new(|cx| settings::SettingsView::new(theme.clone(), accent, cx));
        PanelRegistry::bind_settings(&settings_view, cx);
        // Search field for the Chat list. Forward each keystroke to the panel (filtering and full-text search are the panel's job).
        let chat_search = cx.new(|cx| EditorView::plain(theme.clone(), theme.fg2, true, cx));
        cx.observe(&chat_search, |workspace, _, cx| {
            workspace.sync_chat_search(cx)
        })
        .detach();
        // Task filter field for the Fleet sidebar (O21). Refresh the copy and repaint on each keystroke.
        let fleet_filter = cx.new(|cx| EditorView::plain(theme.clone(), theme.fg2, true, cx));
        cx.observe(&fleet_filter, |workspace, filter, cx| {
            let query = filter.read(cx).plain_text();
            if workspace.chrome.fleet_filter_query != query {
                workspace.chrome.fleet_filter_query = query;
                cx.notify();
            }
        })
        .detach();
        let mut workspace = Workspace {
            project_sessions: ProjectSessions {
                projects,
                active,
                sessions,
                chat: None,
                chat_active: false,
            },
            theme,
            theme_base,
            focus_handle,
            chrome: ChromeState {
                embedded_synced: None,
                next_terminal_id: 1,
                show_left: true,
                show_bottom: false,
                // When started in fleet mode, the left column defaults to herd (the hero of fleet mode is the Task list).
                show_herd: std::env::var_os("MYCODER_HERD").is_some()
                    || std::env::var_os("MYCODER_FLEET").is_some(),
                fleet_mode: std::env::var_os("MYCODER_FLEET").is_some(),
                chat_search,
                chat_menu: None,
                chat_delete_confirm: None,
                chat_shown: None,
                chat_accent: None,
                chat_restore: None,
                chat_peek: None,
                chat_peek_active: false,
                pending_chat_peek_handoff: None,
                chat_editor_threads_collapsed: false,
                chat_touched: Vec::new(),
                pending_chat_mode: false,
                fleet_cells: Vec::new(),
                new_task: None,
                captain_proposals: Vec::new(),
                captain_recommendations: Vec::new(),
                captain_inflight: HashMap::new(),
                captain_wake_scheduled: std::collections::HashSet::new(),
                captain_wakes_since_rotation: HashMap::new(),
                captain_recent: HashMap::new(),
                captain_appointing: false,
                stage_columns: 1,
                stage_width: 1200.,
                stage_pinned: Vec::new(),
                stage_tabs: HashMap::new(),
                fleet_repository: None,
                fleet_grids: HashMap::new(),
                fleet_worktrees: HashMap::new(),
                hide_external_worktrees: false,
                fleet_filter,
                fleet_filter_query: String::new(),
                fleet_sort: Default::default(),
                fleet_task_scroll: gpui::ScrollHandle::new(),
                fleet_task_scrollbar: ui::ScrollbarState::new(),
                fleet_selection: Vec::new(),
                fleet_selection_anchor: None,
                adopt_as_task: std::collections::HashSet::new(),
                pending_task_prompts: HashMap::new(),
                pending_task_agents: HashMap::new(),
                held_proposal_rows: HashMap::new(),
                task_conflicts: HashMap::new(),
                task_integration_blocked: HashMap::new(),
                task_creations: Vec::new(),
                next_task_creation_id: 0,
                #[cfg(test)]
                proposal_row_crash: None,
                fleet_cell_menu: None,
                fleet_bottom_view: FleetBottomView::News,
                agent_full_screen: std::env::var_os("MYCODER_AGENT_FULLSCREEN").is_some(),
                pending_agent_full_screen_toggle: false,
                bottom_height: BOTTOM_DOCK_HEIGHT,
                resizing_bottom: false,
                side_pane_ratio: 0.44,
                resizing_side: None,
                resize_start_y: 0.0,
                resize_start_height: 0.0,
                // Default is hub: in the bridge side pane (portrait to square) only the hub can be laid out with relative
                // coordinates; fan/tree/cards need a landscape layout (fixed height). If Captain is appointed, the center becomes Captain.
                graph_view: match std::env::var("MYCODER_GRAPH").as_deref() {
                    Ok("fan") => GraphView::Fan,
                    Ok("tree") => GraphView::Tree,
                    Ok("card") => GraphView::Card,
                    _ => GraphView::Hub,
                },
                fleet_clock: false,
                show_settings: std::env::var_os("MYCODER_SETTINGS").is_some()
                    || (!settings::get(cx).onboarded
                        && !(cfg!(debug_assertions)
                            && std::env::var_os("MYCODER_SCREENSHOT").is_some())),
                settings_view,
                pending_settings_command: None,
                pending_open_settings_json: false,
                pending_external_open: Vec::new(),
                pending_external_goto: Vec::new(),
                confetti: std::env::var_os("MYCODER_CONFETTI").is_some(),
                resize_start_x: 0.0,
                resize_start_width: 0.0,
                explorer_width: DOCK_WIDTH,
                resizing_explorer: false,
                explorer_scroll: gpui::UniformListScrollHandle::new(),
                explorer_scrollbar: ui::ScrollbarState::new(),
                herd_scrollbar: ui::ScrollbarState::new(),
                explorer_focus: cx.focus_handle(),
                explorer_clicked_file: None,
                should_move_window: false,
                rail_drag: None,
                rail_focus: cx.focus_handle(),
                threads_focus: cx.focus_handle(),
                herd_list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(240.)),
                herd_list_shape: Default::default(),
                herd_current_row_bounds: Default::default(),
                control_focus: cx.focus_handle(),
                herd_solo_expanded: true,
                herd_to_check: false,
                task_renaming: None,
                terminal_renaming: None,
                floating_terminal: None,
                conflicts: None,
                conflict_view: None,
                focus_next_frame: None,
                pending_font_picker: None,
                pending_shell_picker: false,
                pending_first_thread: false,
                pending_terminal_shell_menu: None,
                pending_float_to_dock: false,
                statusbar_menu: None,
                task_details: None,
                auto_branches: HashMap::new(),
            },
            overlays: WorkspaceOverlays {
                picker: None,
                picker_mode: PickerMode::Files,
                picker_files: Vec::new(),
                picker_themes: Vec::new(),
                picker_fonts: Vec::new(),
                picker_font_key: "",
                picker_shells: Vec::new(),
                picker_shell_dock: None,
                picker_agent_threads: Vec::new(),
                theme_before_preview: None,
                picker_input: None,
                picker_subscriptions: Vec::new(),
                color_picker: None,
                rail_menu: None,
                tab_menu: None,
                worktree_delete: None,
                quit_confirm: None,
                add_project_dialog_open: false,
                pending_project_switch: None,
                shortcut_sheet: None,
                keymap_editing: None,
                // offscreen QA: MYCODER_ABOUT=1 opens the About modal at startup (same mechanism as MYCODER_SETTINGS).
                about: std::env::var_os("MYCODER_ABOUT").map(|_| cx.focus_handle()),
                usage_popover: None,
                ports: None,
                inbox: None,
                resources: None,
                tool_modal: None,
                tools_launcher: None,
                cleanup: None,
                usage_stats: None,
                thread_history: None,
                project_flash: None,
                project_flash_gen: 0,
            },
            notifications: NotificationCenter {
                toasts: Vec::new(),
                toast_gen: 0,
                crash_notice: None,
                news: Vec::new(),
                inbox: Vec::new(),
            },
            persistence: WorkspacePersistence {
                session_writer: None,
                storage: None,
            },
            updater: UpdateController { status: None },
            window_active: true,
            visual_tick: 0,
            visual_ticker: false,
            control_summary: None,
            control_summary_gen: 0,
            auto_save_generation: 0,
            focus_recovery_installed: false,
            restored_source_map: source_map,
            window_handle: None,
        };
        workspace.refresh_all_git_status(cx); // git coloring of tree/tabs + branch of each herd space (M14 ①)
                                              // Development: MYCODER_GIT_PANEL=1 screenshots with the git operations panel (source control) open.
        if std::env::var_os("MYCODER_GIT_PANEL").is_some() {
            workspace
                .git_panel
                .update(cx, |panel, cx| panel.set_open(true, cx));
            workspace.refresh_git_status(cx);
        }
        // Development: MYCODER_BRANCH_MENU=1 screenshots with the branch/worktree menu open.
        if std::env::var_os("MYCODER_BRANCH_MENU").is_some() {
            workspace.toggle_branch_menu(point(px(90.), px(44.)), cx);
        }
        // Development: MYCODER_TERMINAL=1 screenshots with the bottom-dock terminal open.
        if std::env::var_os("MYCODER_TERMINAL").is_some() {
            workspace.chrome.show_bottom = true;
            workspace.terminal_dock.update(cx, |dock, cx| {
                dock.ensure_active(cx);
            });
        }
        // Development: MYCODER_COLOR_PICKER=1 (or a hex string) screenshots with the color picker open (Peacock extension check).
        if let Ok(probe) = std::env::var("MYCODER_COLOR_PICKER") {
            let hex = if probe == "1" {
                String::new()
            } else {
                probe.trim_start_matches('#').to_string()
            };
            workspace.overlays.color_picker = Some(ColorPickerState {
                project_index: workspace.project_sessions.active,
                position: point(px(RAIL_WIDTH), px(12.)),
                hex,
                focus: cx.focus_handle(),
            });
        }
        // Development: MYCODER_RAIL_MENU=1 screenshots with a rail item's right-click menu open (M10-2).
        // Also show the worktree/branch deletion row by treating the active slot as a worktree tab.
        // (double confirmation was unified into a confirmation dialog on 2026-07-27 — use `MYCODER_WORKTREE_DELETE_PROBE`)
        if std::env::var_os("MYCODER_RAIL_MENU").is_some() {
            let active = workspace.project_sessions.active;
            if let Some(slot) = workspace.project_sessions.slot_mut(active) {
                slot.worktree_branch = Some("feature/login".to_string());
            }
            workspace.overlays.rail_menu = Some(RailMenuState {
                project_index: workspace.project_sessions.active,
                position: point(px(RAIL_WIDTH), px(12.)),
            });
        }
        // Development: MYCODER_COMPLETION=1 screenshots with the completion popup (sample candidates) open.
        if std::env::var_os("MYCODER_COMPLETION").is_some() {
            let sample = |label: &str, detail: &str, kind: &str| CompletionItem {
                label: SharedString::from(label.to_string()),
                insert_text: label.to_string(),
                detail: Some(SharedString::from(detail.to_string())),
                kind: SharedString::from(kind.to_string()),
                caret: None,
            };
            workspace.completion = Some(CompletionState {
                items: vec![
                    sample("push_str", "fn(&mut self, string: &str)", "fn"),
                    sample("push", "fn(&mut self, ch: char)", "fn"),
                    sample("PathBuf", "struct std::path::PathBuf", "type"),
                    sample("parse", "fn(&self) -> Result<F>", "fn"),
                    sample("println!", "macro", "•"),
                ],
                prefix: String::new(),
                selected: 1,
                position: point(px(380.), px(210.)),
                focus: cx.focus_handle(),
                slash: false,
            });
        }
        // Development: MYCODER_NAMING=1 screenshots with the new-file naming input at the root open.
        if std::env::var_os("MYCODER_NAMING").is_some() {
            if let Some(root) = workspace
                .active_worktree()
                .map(|worktree| worktree.root().to_path_buf())
            {
                workspace.explorer.update(cx, |explorer, cx| {
                    explorer.set_naming(
                        ExplorerNaming {
                            kind: NamingKind::NewFile,
                            parent: root,
                            target: None,
                            value: "new_file.rs".to_string(),
                            focus: cx.focus_handle(),
                        },
                        cx,
                    )
                });
            }
        }
        // Setting a destination reserves prefill, so first tell it "we are only looking at active".
        workspace.sync_agent_on_screen(cx);
        // Fleet can operate all Tasks' composers at once, so set destinations for all sessions, not just active.
        for index in 0..workspace.project_sessions.projects.len() {
            workspace.update_agent_destination_for(index, cx);
        }
        workspace.start_watcher(cx); // file watching for the active project (M10 watch infrastructure)
        workspace.loaded = true;
        workspace.schedule_agent_registry_refresh(cx); // ACP registry refresh (in the background after 12s)
        workspace.check_crash_notice(cx); // notice about a previous crash (M13, consumes the pending marker once)
        workspace.check_update_notice(cx); // "What's new" on first launch after an update (O45, H17, once)
                                           // Development: MYCODER_UPDATE_PROBE="x.y.z" paints the chip directly (no network needed).
        if let Ok(version) = std::env::var("MYCODER_UPDATE_PROBE") {
            if !version.is_empty() {
                let action = updater::UpdateAction::InstallDmg {
                    dmg_url: String::new(),
                };
                workspace.updater.status = Some((
                    updater::UpdateInfo { version, action },
                    UpdateState::Available,
                ));
            }
        }
        if let Some(handle) = storage_handle {
            // Pass the same handle to the Agent panel too (thread persistence, M12-1; share one worker).
            for (index, session) in workspace.project_sessions.sessions.iter().enumerate() {
                if let Some(slot) = workspace.project_sessions.projects.get(index) {
                    let scope = slot.task_space.id.0.clone();
                    let legacy = slot.name.to_string();
                    session.agent_panel.update(cx, |panel, cx| {
                        panel.set_storage_for_scope(handle.clone(), scope, &legacy, cx)
                    });
                } else {
                    session
                        .agent_panel
                        .update(cx, |panel, cx| panel.set_storage(handle.clone(), cx));
                }
            }
            workspace.persistence.session_writer =
                window_id.map(|id| WindowSessionWriter::new(handle.clone(), id));
            workspace.persistence.storage = Some(handle);
            workspace.restore_task_spaces(cx);
            if let Some(storage) = &workspace.persistence.storage {
                for slot in &workspace.project_sessions.projects {
                    let _ = storage.record_local_project(
                        &slot.worktree.root().to_string_lossy(),
                        slot.name.as_ref(),
                    );
                }
            }
        }
        // When settings change, redistribute effective values to all editors and repaint (live font_size/tab_size/soft_wrap).
        // Theme follows too (hand-edited settings.json, CLI or another window all propagate via ~1.2s poll; chips/
        // selectors have already applied the theme and the name matches, so it is a no-op — no double application).
        // When only color overrides (theme_overrides) change, reapply them to the pre-override theme (without re-reading).
        cx.observe_global::<settings::SettingsGlobal>(|workspace, cx| {
            let name = settings::get(cx).theme;
            let mut base = workspace.theme_base.clone();
            if base.name.as_ref() != name {
                let resolved = theme_core::resolve(&name, workspace.themes_dir(cx).as_deref());
                if resolved.name != base.name {
                    base = resolved;
                }
            }
            let mut theme = base.clone();
            settings::apply_theme_overrides(&mut theme, cx);
            if theme != workspace.theme {
                workspace.theme_base = base;
                workspace.apply_theme(theme, cx);
            }
            workspace.apply_editor_settings(cx);
            // Floating terminal transparency (O25): apply a changed opacity to its terminals live.
            let opacity = settings::get(cx).terminal_float_opacity as f32;
            if let Some(dock) = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .map(|f| f.dock.clone())
            {
                if (dock.read(cx).background_alpha() - opacity).abs() > 0.001 {
                    dock.update(cx, |dock, cx| dock.set_background_alpha(opacity, cx));
                }
            }
            cx.notify();
        })
        .detach();
        // Usage (O11): when an agent's rate limit arrives, repaint the status bar and popover (all windows).
        cx.observe_global::<agent_panel::usage::UsageLimits>(|_workspace, cx| cx.notify())
            .detach();
        cx.on_app_quit(|workspace, _cx| {
            workspace.stop_language_servers();
            async {}
        })
        .detach();
        workspace.save_state(cx); // write state at startup (for restore after restart)
        workspace
    }

    /// Restore the tab row after startup. Feed each project's record into its slot (inactive ones are restored lazily),
    /// actually opening only the active project's tabs.
    pub fn restore_open_file(
        &mut self,
        restored: &[RestoredTabs],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `restored` is in the same order as `sources` at construction. Unopened sources are not in `projects`, so
        // map by the construction-time correspondence, not by index (shifting would put another project's tabs in).
        let source_map = std::mem::take(&mut self.restored_source_map);
        for (index, source_index) in source_map.iter().enumerate() {
            let Some(tabs) = restored.get(*source_index) else {
                continue;
            };
            if let Some(slot) = self.project_sessions.projects.get_mut(index) {
                slot.open_files = tabs.files.clone();
                slot.active_file = tabs.active;
                slot.pinned_files = tabs.pinned.clone();
            }
        }
        self.open_slot_files(window, cx);
        self.loaded = true;
        // Overwrite the empty-tab state written by the constructor with the actual tab row after restoration.
        self.save_state(cx);
    }

    /// Open multiple files in order as tabs of the active project (last one active).
    /// Used from external entry points (multiple files at startup, development hooks).
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in paths {
            self.open_file(path, window, cx);
        }
    }

    /// Slot of the project currently being viewed. **`None` during Chat** (Chat belongs to no project).
    pub(crate) fn active_slot(&self) -> Option<&ProjectSlot> {
        if self.project_sessions.chat_active {
            return None;
        }
        self.project_sessions
            .projects
            .get(self.project_sessions.active)
    }

    /// Key of the active repository (unit that binds a desk / fleet).
    pub(crate) fn active_repository_key(&self) -> Option<&str> {
        self.active_slot().map(ProjectSlot::repository_key)
    }

    /// Editor of the currently active tab (`None` if absent or an image tab). All editing/search/LSP entry points go
    /// through here, so those features naturally no-op on image tabs.
    pub(crate) fn active_editor(&self) -> Option<Entity<EditorView>> {
        self.tabs
            .get(self.active_tab)
            .and_then(|tab| tab.editor().cloned())
    }

    /// File path of the active tab.
    pub(crate) fn active_tab_path(&self) -> Option<PathBuf> {
        self.tabs.get(self.active_tab).map(|tab| tab.path.clone())
    }

    /// Map tab row `index` to its position in the remembered file list (`open_files`, excluding temporary tabs).
    /// For a temporary tab (terminal, diff, etc.), use the position of the first file after it (or the list length). On reopen,
    /// files are stacked after kept terminal tabs, so adding the number of terminals to this position returns the same tab (O24).
    pub(crate) fn file_position_of_tab(&self, index: usize) -> usize {
        self.tabs
            .iter()
            .take(index)
            .filter(|tab| !tab.transient)
            .count()
    }

    /// Write the current tab row back to the active slot (sync the source of truth for persistence and switch restore).
    pub(crate) fn sync_active_slot(&mut self) {
        // Do not persist temporary tabs (diff, etc.).
        let files: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter(|tab| !tab.transient)
            .map(|tab| tab.path.clone())
            .collect();
        let active_file = self
            .file_position_of_tab(self.active_tab)
            .min(files.len().saturating_sub(1));
        let pinned: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter(|tab| tab.pinned && !tab.transient)
            .map(|tab| tab.path.clone())
            .collect();
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.open_files = files;
            slot.active_file = active_file;
            slot.pinned_files = pinned;
        }
    }

    /// Open a temporary tab such as a diff (not persisted; read-only is set up by the caller's buffer).
    pub(crate) fn open_transient_tab(
        &mut self,
        title_path: PathBuf,
        buffer: Buffer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == title_path) {
            // Rebuild an existing diff tab (its content is stale, so close and reopen).
            self.close_tab_at(index, window, cx);
        }
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        self.exit_agent_full_screen(cx); // an open diff will not appear while fullscreen
        let theme = self.theme.clone();
        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let editor = cx.new(|cx| EditorView::new(buffer, theme, accent, cx));
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        let observation = cx.observe(&editor, Self::on_editor_changed);
        let input_subscription = cx.subscribe_in(&editor, window, Self::on_editor_typed);
        let hover_subscription = cx.subscribe_in(&editor, window, Self::on_editor_hover);
        let link_subscription = cx.subscribe_in(&editor, window, Self::on_preview_link);
        let blur_subscription = self.auto_save_on_blur(&editor, window, cx);
        self.tabs.push(EditorTab {
            path: title_path,
            content: TabContent::Editor {
                editor,
                _observation: observation,
                _input_subscription: input_subscription,
                _hover_subscription: hover_subscription,
                _link_subscription: link_subscription,
                _blur_subscription: blur_subscription,
            },
            transient: true,
            pinned: false,
            preview: false,
        });
        self.active_tab = self.tabs.len() - 1;
        // Showing a temporary tab (diff, etc.) = moved away from the Agents surface.
        self.select_surface(SurfaceSelection::Editor);
        cx.notify();
    }

    /// Reopen files recorded in the active slot in order (tab restore). Skip files that no longer exist.
    /// Used on rail/branch switch and startup restore.
    pub(crate) fn open_slot_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The whole tab row is replaced (rail/branch switch), so fold the ⌘F bar and hover.
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        // Rail and thread list must not lose key targets to tab restoration.
        let chrome_focus = [&self.chrome.rail_focus, &self.chrome.threads_focus]
            .into_iter()
            .find(|handle| handle.is_focused(window))
            .cloned();
        // Restore pins after opening all tabs (each `open_loaded_file` rewrites the slot with the current tab row,
        // so save them first).
        let (files, active_file, pinned) = match self.active_slot() {
            Some(slot) => (
                slot.open_files.clone(),
                slot.active_file,
                slot.pinned_files.clone(),
            ),
            None => return,
        };
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        // Terminal tabs (O24) are not files: keep them without reopening (the shell keeps running across branch switches).
        // File tabs are stacked after them, so shift the selection position accordingly.
        // Do not reopen change-review tabs (temporary) — stop loading them as if they were closed (R02).
        let reviews: Vec<Entity<ReviewView>> = self
            .tabs
            .iter()
            .filter_map(|tab| match &tab.content {
                TabContent::Review(review) => Some(review.clone()),
                _ => None,
            })
            .collect();
        self.tabs.retain(EditorTab::is_terminal);
        for review in &reviews {
            self.review_tab_closed(review, cx);
        }
        self.active_tab = 0;
        let first_file = self.tabs.len();
        for path in files {
            if host.metadata(&path).is_ok() {
                // Background loading would scramble tab order by completion order, so open local restores synchronously
                // (local FS stat/read takes microseconds; acceptable on the UI thread).
                self.open_file_sync(path, window, cx);
            }
        }
        if first_file + active_file < self.tabs.len() {
            self.select_tab(first_file + active_file, window, cx);
        }
        self.restore_tab_pins(&pinned);
        self.restore_chrome_focus_after_tabs(chrome_focus, window, cx);
    }

    /// Tab restoration (`open_slot_files`) **does not change the key target**.
    ///
    /// Restoration calls `window.focus(editor)` for each file. If this happens while ↑/↓ are being
    /// typed on the rail, keys stop going to the rail from that moment ("it suddenly stops when I
    /// keep pressing"). Restoration only runs on a session's first display, so it looks like it
    /// **stops only when crossing a particular project** (user report 2026-09-19). If the rail was
    /// the target, restore it after restoration.
    fn restore_chrome_focus_after_tabs(
        &mut self,
        chrome_focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = chrome_focus else {
            return;
        };
        window.focus(&handle, cx);
    }

    /// The counterpart for reading/writing files. A project uses its worktree's host,
    /// **Chat has no slot, so always this machine**.
    pub(crate) fn active_host(&self) -> Option<Arc<dyn host::Host>> {
        if self.chat_mode() {
            return Some(host::LocalHost::shared());
        }
        self.active_worktree()
            .map(|worktree| worktree.host().clone())
    }

    pub(crate) fn active_worktree(&self) -> Option<Rc<Worktree>> {
        self.active_slot().map(|slot| slot.worktree.clone())
    }

    /// Reread the active project's git status (coloring of tree/tabs). Empty on no git/failure.
    /// Reflects disk state, so call on switch/open (unsaved in-progress diffs are the gutter's job).
    /// Collect and apply git status (tree/tab colors, branch, panel snapshot) **in the background**.
    /// Discard stale results by generation number (same pattern as gutter diff). Never call git on the UI thread (ARCHITECTURE §9).
    pub(crate) fn refresh_git_status(&mut self, cx: &mut Context<Self>) {
        self.refresh_git_status_for(self.project_sessions.active, cx);
    }

    /// Fill git status for all slots (each worktree space's **current branch**) in the background, so herd/⌘O can show
    /// branches for inactive spaces too (`refresh_git_status` is active-only, M14 ①).
    /// Run on startup and when rail slots change. Each slot spawns its own background task (stale results discarded by generation).
    pub(crate) fn refresh_all_git_status(&mut self, cx: &mut Context<Self>) {
        for index in 0..self.project_sessions.sessions.len() {
            self.refresh_git_status_for(index, cx);
        }
    }

    pub(crate) fn refresh_git_status_for(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let Some(worktree) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.worktree.clone())
        else {
            if let Some(session) = self.project_sessions.sessions.get_mut(session_index) {
                session.repository.status.clear();
                let git_panel = session.git_panel.clone();
                git_panel.update(cx, |panel, cx| panel.clear_snapshot(cx));
            }
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let base = self.project_sessions.projects[session_index]
            .task_space
            .base_oid
            .clone()
            .unwrap_or_else(|| "HEAD".to_string());
        let Some(session) = self.project_sessions.sessions.get_mut(session_index) else {
            return;
        };
        session.repository.refresh_generation =
            session.repository.refresh_generation.wrapping_add(1);
        let generation = session.repository.refresh_generation;
        cx.spawn(async move |workspace, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move {
                    let status = project::git_status_on(host.as_ref(), &root);
                    let branch = project::git_current_branch_on(host.as_ref(), &root);
                    let changes = project::git_changes_on(host.as_ref(), &root);
                    let history = project::git_log_graph_on(host.as_ref(), &root, 30);
                    let slug = project::github_slug_on(host.as_ref(), &root);
                    let remote =
                        project::worktree_status_on(host.as_ref(), &root).unwrap_or_default();
                    let mut task_files =
                        project::git_diff_files_on(host.as_ref(), &root, &base).unwrap_or_default();
                    // Untracked files do not appear in git diff. Do not drop files the agent just created.
                    // Count lines with the same rules as change review (otherwise the heading toggle and sidebar `+N −M`
                    // showed fewer than the review heading). Read at most UNTRACKED_COUNT_BYTES per update.
                    let mut count_budget = UNTRACKED_COUNT_BYTES;
                    // A project with build output outside gitignore can report tens of
                    // thousands of untracked files. A linear scan here made every git
                    // refresh O(status × task_files) on a background thread.
                    let task_file_paths: std::collections::HashSet<_> =
                        task_files.iter().map(|file| file.path.clone()).collect();
                    for (path, kind) in &status {
                        if *kind == StatusKind::Untracked && !task_file_paths.contains(path) {
                            let size = host
                                .metadata(path)
                                .map_or(u64::MAX, |metadata| metadata.len);
                            let added = if size <= project::review::MAX_TEXT_BYTES as u64
                                && size <= count_budget
                            {
                                count_budget -= size;
                                host.read_file(path).map_or(0, |content| {
                                    project::review::untracked_line_count(&content.bytes)
                                })
                            } else {
                                0
                            };
                            task_files.push(project::DiffFile {
                                path: path.clone(),
                                kind: *kind,
                                added,
                                deleted: 0,
                            });
                        }
                    }
                    // **Ask git** whether this is a linked worktree (i.e. a removable worktree) (2026-07-27).
                    // Previously the only basis was whether it was opened as a worktree in this session, so after a restart
                    // a linked worktree lost its delete menu and there was no way to remove it.
                    // First in the list is the main worktree; if we are in any other, it is linked.
                    let linked = {
                        let worktrees = project::git_worktrees_on(host.as_ref(), &root);
                        let canonical = paths::canonicalize(&root).unwrap_or_else(|_| root.clone());
                        worktrees
                            .iter()
                            .skip(1)
                            .find(|worktree| {
                                let path = paths::canonicalize(&worktree.path)
                                    .unwrap_or_else(|_| worktree.path.clone());
                                path == canonical
                            })
                            .map(|worktree| worktree.branch.clone())
                    };
                    // For a folder that got `git init` after opening, the repository id recorded at open time (root stand-in)
                    // disagrees with git's value. Without a reread, a Task cut later is treated as another repo and falls out
                    // of the lineage (user report 2026-10-03, engineer_education_tool).
                    // Do not reread non-git folders (keep the value from open time).
                    let repository_id = project::git_repository_id_on(host.as_ref(), &root);
                    (
                        status,
                        branch,
                        changes,
                        history,
                        slug,
                        remote,
                        linked,
                        task_files,
                        repository_id,
                    )
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                let Some(session) = workspace.project_sessions.sessions.get_mut(session_index)
                else {
                    return;
                };
                if session.repository.refresh_generation != generation {
                    return; // stale result (another refresh ran after it)
                }
                let (
                    status,
                    branch,
                    changes,
                    history,
                    slug,
                    remote,
                    linked,
                    task_files,
                    repository_id,
                ) = snapshot;
                session.repository.status = status.into_iter().collect();
                session.repository.task_files = task_files;
                let git_panel = session.git_panel.clone();
                git_panel.update(cx, |panel, cx| {
                    panel.set_snapshot(
                        RepositorySnapshot {
                            changes,
                            history,
                            github_slug: slug,
                            ahead: remote.ahead,
                            behind: remote.behind,
                            dirty: remote.dirty,
                        },
                        cx,
                    );
                });
                if let Some(slot) = workspace.project_sessions.projects.get_mut(session_index) {
                    slot.branch = branch.clone();
                    // If git says "linked worktree", that is always right (regardless of launch path).
                    // If it was the main worktree, return to None — do not create a path to delete main.
                    slot.worktree_branch =
                        linked.map(|linked| linked.or(branch).unwrap_or_default());
                }
                if let Some(repository_id) = repository_id {
                    workspace.update_repository_id(session_index, repository_id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// If the repository id read from git differs from the slot's, replace it and write to the ledger (git init after open).
    /// Do nothing if unchanged.
    pub(crate) fn update_repository_id(
        &mut self,
        session_index: usize,
        repository_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get_mut(session_index) else {
            return;
        };
        if slot.task_space.repository_id == repository_id {
            return;
        }
        slot.task_space.repository_id = repository_id;
        self.persist_new_task_space(session_index, cx);
    }

    /// Git status colors (UI-SPEC §1.3: color is concentrated on identification; reuse theme diagnostic/git tokens).
    pub(crate) fn git_tint(theme: &Theme, status: StatusKind) -> Hsla {
        match status {
            StatusKind::Untracked | StatusKind::Added => theme.ok, // green
            StatusKind::Modified => theme.warn,                    // amber
            StatusKind::Deleted | StatusKind::Conflicted => theme.err, // red
        }
    }

    // One-character git status badge (shown at the end of tree rows).
    pub(crate) fn git_letter(status: StatusKind) -> &'static str {
        match status {
            StatusKind::Untracked => "U",
            StatusKind::Added => "A",
            StatusKind::Modified => "M",
            StatusKind::Deleted => "D",
            StatusKind::Conflicted => "!",
        }
    }

    // ── branch / worktree menu (M8: cross-branch completion) ──

    // Click ⎇ in the titlebar to toggle the branch/worktree menu.
    // Toggle the ⎇ menu. Enumerate branches/worktrees in the background and open only once all are ready (never block UI).
}

impl ProjectSessions {
    /// Explicit accessor for the active session (explicit form of the implicit Deref).
    pub(crate) fn active_session(&self) -> &ProjectSession {
        &self.sessions[self.active]
    }

    pub(crate) fn active_session_mut(&mut self) -> &mut ProjectSession {
        &mut self.sessions[self.active]
    }
}

impl Workspace {
    /// Active session (explicit form). **New code should use this instead of `self.<session field>` via Deref**
    /// (make the dependence on the active-at-access-time visible in code; §7.5-5).
    pub(crate) fn session(&self) -> &ProjectSession {
        self.project_sessions.active_session()
    }

    pub(crate) fn session_mut(&mut self) -> &mut ProjectSession {
        self.project_sessions.active_session_mut()
    }
}
