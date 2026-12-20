use crate::workspace::*;

// ── Development probes (debug builds only) ──
// Only entry points that drive offscreen verification from MYCODER_* environment variables live here.
// Every item is `#[cfg(debug_assertions)]`. Do not put production code here (it would end up in release).

impl Workspace {
    /// Development: open the Agent tab rename modal (offscreen verification, #4).
    #[cfg(debug_assertions)]
    pub fn debug_tab_rename(&mut self, cx: &mut Context<Self>) {
        // With the right dock gone, select the Agents tab to show the Agent surface.
        self.select_surface(SurfaceSelection::Agent);
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.debug_start_rename(cx));
        cx.notify();
    }

    /// Development: open `/` completion in the Agent panel composer (`MYCODER_SLASH_PROBE`, offscreen verification for O2).
    /// `fake` = feed in a fake command list (`MYCODER_SLASH_PROBE_FAKE=1`).
    #[cfg(debug_assertions)]
    pub fn debug_slash_probe(
        &mut self,
        text: &str,
        fake: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // With the right dock gone, select the Agents tab to show the Agent surface.
        self.select_surface(SurfaceSelection::Agent);
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| {
                panel.debug_slash_probe(text, fake, window, cx)
            });
        cx.notify();
    }

    /// Development: verify composer `!` (shell mode, #37) offscreen (`MYCODER_SHELL_PROBE`).
    /// Run a sample command through the real path and capture the `!` line, composer hint and the chip to be attached.
    /// `expanded` = leave long output open / `chat` = a chat with no folder (show the reason without running) /
    /// `chat-folder` = run in a chat whose folder was created by a sample conversation.
    #[cfg(debug_assertions)]
    pub fn debug_shell_probe(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        match mode {
            "chat" | "chat-folder" => {
                self.set_chat_mode(true, window, cx);
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| {
                        if mode == "chat-folder" {
                            panel.debug_seed_chat(cx);
                        }
                        panel.debug_shell_probe(mode, window, cx);
                    });
                }
            }
            _ => {
                // With the right dock gone, select the Agents tab to show the Agent surface.
                self.select_surface(SurfaceSelection::Agent);
                self.active_session_mut()
                    .agent_panel
                    .update(cx, |panel, cx| panel.debug_shell_probe(mode, window, cx));
            }
        }
        cx.notify();
    }

    /// Development: verify usage (O11) offscreen (`MYCODER_USAGE_PROBE`, commands separated by `;` and run in order).
    ///
    /// `limits` / `near` / `blocked` = feed rate limits into the current thread (same `on_event` as production) /
    /// `codex` = put Codex values directly into the store (**do not start codex app-server**) /
    /// `keys` = put values of a different key of the same Claude Code (different store, only auth-related env differs) /
    /// `codex-loading` / `codex-failed` = Codex read-in-progress / failed rows /
    /// `seed` = write 12 days of usage into an isolated DB (only with `MYCODER_HOME`), including turns without reports /
    /// `popover` = open the popover as if the chip were clicked (Codex does not ask) / `stats` = the statistics screen.
    #[cfg(debug_assertions)]
    pub fn debug_usage_probe(
        &mut self,
        commands: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for command in commands
            .split(';')
            .map(str::trim)
            .filter(|command| !command.is_empty())
        {
            match command {
                "limits" | "near" | "blocked" => {
                    // With the right dock gone, select the Agents tab to show the Agent surface.
                    self.select_surface(SurfaceSelection::Agent);
                    self.active_session_mut()
                        .agent_panel
                        .update(cx, |panel, cx| panel.debug_seed_rate_limits(command, cx));
                }
                "codex" => agent_panel::usage::debug_seed_codex_limits(cx),
                // Values of a different key of the same Claude Code (different store, auth-related env only, R08).
                "keys" => agent_panel::usage::debug_seed_other_keys(cx),
                "codex-loading" => agent_panel::usage::debug_set_codex_read(
                    agent_panel::usage::CodexRead::Loading,
                    cx,
                ),
                "codex-failed" => agent_panel::usage::debug_set_codex_read(
                    agent_panel::usage::CodexRead::Failed(SharedString::from(
                        "codex account authentication required to read rate limits",
                    )),
                    cx,
                ),
                "seed" => self.debug_seed_usage_rows(),
                "popover" => {
                    let anchor = window.viewport_size().width - px(300.);
                    self.open_usage_popover(anchor, false, window, cx);
                }
                "stats" => self.open_usage_stats(&UsageStats, window, cx),
                other => eprintln!("MYCODER_USAGE_PROBE: unknown command {other}"),
            }
        }
        cx.notify();
    }

    /// Development: write 12 days of usage to the ledger (`MYCODER_USAGE_PROBE=seed`). To avoid dirtying the real DB,
    /// only write when isolated with `MYCODER_HOME`. Include turns with no report (verify R08's `—` / `≥`):
    /// today's last Claude turn has no tokens, two days ago the first Claude turn has no cost,
    /// and yesterday's Codex has no token reports at all.
    #[cfg(debug_assertions)]
    fn debug_seed_usage_rows(&self) {
        if std::env::var_os("MYCODER_HOME").is_none() {
            eprintln!(
                "MYCODER_USAGE_PROBE=seed: no MYCODER_HOME, so not writing (protecting the real DB)"
            );
            return;
        }
        let Some(storage) = self.persistence.storage.as_ref() else {
            eprintln!("MYCODER_USAGE_PROBE=seed: no DB");
            return;
        };
        let now = agent_panel::now_unix_ms();
        const HOUR: i64 = 3_600_000;
        for day in 0..12_i64 {
            let turns = [
                (
                    "Claude Code",
                    3 + day % 4,
                    38_000 + day * 5_300,
                    Some(0.42 + day as f64 * 0.11),
                ),
                ("Codex", (day % 3) + 1, 21_000 + (day % 5) * 9_000, None),
            ];
            for (agent, count, tokens, cost) in turns {
                if agent == "Codex" && day % 4 == 3 {
                    continue; // a day without Codex usage
                }
                for turn in 0..count {
                    let tokens_reported = !(day == 1 && agent == "Codex"
                        || day == 0 && agent == "Claude Code" && turn == count - 1);
                    let cost_reported = !(day == 2 && agent == "Claude Code" && turn == 0);
                    let record = storage::TurnUsageRecord {
                        thread_id: format!("probe-{agent}"),
                        agent: agent.to_string(),
                        ended_at: now - day * 24 * HOUR - turn * HOUR,
                        tokens: tokens_reported.then_some(storage::TurnTokenCounts {
                            input: tokens as u64 / 4,
                            output: tokens as u64 / 4,
                            cached_read: tokens as u64 / 2,
                            cached_write: 0,
                            total: tokens as u64,
                        }),
                        cost_usd: cost
                            .filter(|_| cost_reported)
                            .map(|cost| cost / count as f64),
                        session_cost_usd: None,
                    };
                    if let Err(error) = storage.record_turn_usage(&record) {
                        eprintln!("MYCODER_USAGE_PROBE=seed: could not write: {error:#}");
                        return;
                    }
                }
            }
        }
    }

    /// Development: set up each state on a thread and open it (verify tab/beacon/footer/rail status displays offscreen, #).
    #[cfg(debug_assertions)]
    /// Development: drive a pseudo tear-off directly (coordinates equivalent to dropping outside the slot → new window, M13).
    /// A real mouse release outside the slot cannot be automated, so verify the `tear_off_rail_item` path mechanically.
    #[cfg(debug_assertions)]
    pub fn debug_tear_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = cx.windows().len();
        let index = self.project_sessions.active;
        self.tear_off_rail_item(index, point(px(-120.), px(200.)), window, cx);
        println!("tearoff: windows {} -> {}", before, cx.windows().len());
    }

    pub fn debug_set_activities(&mut self, cx: &mut Context<Self>) {
        // With the right dock gone, select the Agents tab to show the Agent surface.
        self.select_surface(SurfaceSelection::Agent);
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.debug_set_activities(cx));
        // News feed (P2) paint verification: add demo rows using the same mapping as real transitions (news_text_for_phase).
        if self.notifications.news.is_empty() {
            let statuses = self.active_session_mut().agent_panel.read(cx).statuses();
            let demo = [
                (TaskPhase::Blocked, Some("Allow writing to workspace.rs?")),
                (
                    TaskPhase::ReviewReady,
                    Some("All 21 tests green. Next: P2."),
                ),
                (
                    TaskPhase::Failed,
                    Some("cargo check: 2 errors (notify 8.2 API change)"),
                ),
                (TaskPhase::Working, None),
            ];
            for (index, (phase, digest)) in demo.into_iter().enumerate() {
                let (kind, text) = Self::news_text_for_phase(phase, digest);
                let (color, title) = statuses
                    .get(index % statuses.len().max(1))
                    .map(|status| (status.color, status.name.clone()))
                    .unwrap_or((self.theme.fg2, SharedString::from("Task")));
                self.push_news(kind, color, title, text, None);
            }
        }
        cx.notify();
    }

    /// Development: open Fleet and deliver a question with choices to the active thread (O12: capture whether waiting-for-question
    /// shows up as needs-attention, toast and statusbar wait display. The question goes through the real path).
    #[cfg(debug_assertions)]
    pub fn debug_question_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chrome.fleet_mode {
            self.toggle_fleet_mode(&ToggleFleet, window, cx);
        }
        let panel = self.active_session_mut().agent_panel.clone();
        panel.update(cx, |panel, cx| panel.debug_ask_question(cx));
    }

    /// Development: verify thread history (⌘⇧H, O15) offscreen (`MYCODER_HISTORY_PROBE`, `;`-separated).
    ///
    /// `open` (also `1`) = open / `seed` = write sample threads to an isolated DB (only with `MYCODER_HOME`) /
    /// `query:<word>` = put the word in the input / `select:<n>` = pick the nth available row / `confirm` = ⏎ /
    /// `close` = close / `count` = per-category counts to stderr (no titles) /
    /// `handoff` = "continue in a new session" for the current thread /
    /// `menu` = open the current thread's right-click menu /
    /// `linkmenu:<relative path>` = open a transcript link's right-click menu for that file.
    #[cfg(debug_assertions)]
    pub fn debug_history_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        match name {
            "open" | "1" => self.open_thread_history(&ThreadHistory, window, cx),
            "seed" => self.debug_seed_history(),
            "query" => self.debug_history_query(argument, cx),
            "select" => match argument.parse::<usize>() {
                Ok(target) => self.debug_history_select(target, cx),
                Err(error) => {
                    eprintln!("MYCODER_HISTORY_PROBE: could not read select number: {error}")
                }
            },
            "confirm" => self.debug_history_confirm(window, cx),
            "close" => self.close_thread_history(window, cx),
            "count" => eprintln!(
                "MYCODER_HISTORY_PROBE count: {}",
                self.debug_history_counts()
            ),
            "handoff" => {
                let panel = self.active_session_mut().agent_panel.clone();
                let continued = panel.update(cx, |panel, cx| {
                    let index = panel.active_thread();
                    panel.continue_in_new_session(index, cx)
                });
                if !continued {
                    eprintln!(
                        "MYCODER_HISTORY_PROBE: could not hand off (no conversation or running)"
                    );
                }
            }
            "menu" => {
                let panel = self.active_session_mut().agent_panel.clone();
                let position = point(window.viewport_size().width - px(380.), px(76.));
                panel.update(cx, |panel, cx| {
                    let index = panel.active_thread();
                    panel.debug_open_thread_menu(index, position, cx)
                });
            }
            "linkmenu" => {
                let panel = self.active_session_mut().agent_panel.clone();
                let position = point(window.viewport_size().width - px(380.), px(220.));
                let path = self
                    .active_worktree()
                    .map(|worktree| worktree.root().join(argument))
                    .unwrap_or_else(|| PathBuf::from(argument));
                panel.update(cx, |panel, cx| {
                    panel.debug_open_link_menu(path, position, cx)
                });
            }
            other => eprintln!("MYCODER_HISTORY_PROBE: unknown command {other}"),
        }
        cx.notify();
    }

    /// Development (`MYCODER_HISTORY_PROBE=seed`): write sample conversations into the current project, Chat and unopened Tasks
    /// (show that full-text search spans all three places). Only with `MYCODER_HOME` to protect the real DB.
    #[cfg(debug_assertions)]
    fn debug_seed_history(&self) {
        if std::env::var_os("MYCODER_HOME").is_none() {
            eprintln!(
                "MYCODER_HISTORY_PROBE=seed: no MYCODER_HOME, so not writing (protecting the real DB)"
            );
            return;
        }
        let Some(storage) = self.persistence.storage.as_ref() else {
            eprintln!("MYCODER_HISTORY_PROBE=seed: no DB");
            return;
        };
        let Some(scope) = self
            .active_slot()
            .map(|slot| slot.task_space.id.as_str().to_string())
        else {
            eprintln!("MYCODER_HISTORY_PROBE=seed: no project");
            return;
        };
        let task_scope = "space-probe-rope-index".to_string();
        let now = agent_panel::now_unix_ms();
        let task = storage::TaskSpaceRecord {
            id: task_scope.clone(),
            repository_id: "probe".into(),
            root: PathBuf::from("/nonexistent/mycoder-probe/rope-index"),
            branch: Some("task/rope-index".into()),
            title: "rope index".into(),
            kind: storage::SpaceKind::Task,
            phase: storage::TaskPhase::Working,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: now,
            updated_at: now,
        };
        if let Err(error) = storage.upsert_task_space(&task) {
            eprintln!("MYCODER_HISTORY_PROBE=seed: could not write TaskSpace: {error:#}");
        }
        let threads: [(&str, &str, i64, &str, &[(&str, &str)]); 4] = [
            (
                "probe-history-rope",
                "rope boundary bug",
                2,
                scope.as_str(),
                &[
                    ("user", "fix the bug that crashes at the rope boundary"),
                    ("step", "Edit src/rope.rs"),
                    (
                        "agent",
                        "Fixed the boundary handling. The split dropped one last item from rope.",
                    ),
                ],
            ),
            (
                "probe-history-readme",
                "README update",
                5,
                scope.as_str(),
                &[
                    ("user", "add installation steps to the README"),
                    ("agent", "Wrote both Homebrew and manual options."),
                ],
            ),
            (
                "probe-history-chat",
                "Kyoto trip question",
                8,
                chat_core::STORAGE_SCOPE,
                &[
                    ("user", "Where can I ride a ropeway in Kyoto?"),
                    (
                        "agent",
                        "The Eizan Cable and Ropeway continue up Mount Hiei.",
                    ),
                ],
            ),
            (
                "probe-history-task",
                "Index implementation",
                1,
                task_scope.as_str(),
                &[
                    ("user", "Add an index of lines to Rope"),
                    ("agent", "Rope now keeps its line index in a B-tree."),
                ],
            ),
        ];
        for (id, name, color, project, turns) in threads {
            if let Err(error) = storage.upsert_thread(
                id,
                name,
                color,
                project,
                None,
                Some("Claude Code"),
                None,
                12_400,
                200_000,
            ) {
                eprintln!("MYCODER_HISTORY_PROBE=seed: could not write thread: {error:#}");
                return;
            }
            for (role, content) in turns {
                if let Err(error) = storage.insert_turn(id, role, content) {
                    eprintln!("MYCODER_HISTORY_PROBE=seed: could not write utterance: {error:#}");
                    return;
                }
            }
        }
        if let Err(error) = storage.archive_thread("probe-history-readme") {
            eprintln!("MYCODER_HISTORY_PROBE=seed: could not write close marker: {error:#}");
        }
    }

    /// Development: show the project-switch flash (`MYCODER_FLASH_PROBE` paint verification).
    #[cfg(debug_assertions)]
    pub fn debug_project_flash(&mut self, cx: &mut Context<Self>) {
        self.flash_project_name(cx);
    }

    /// Development: acceptance verification of the control tab (P3, `MYCODER_CONTROL_PROBE`). Synthesize five pseudo TaskSpaces
    /// (Working/Blocked/MergeReady/Failed/Planned). Worktree entities share the current root (paint verification only),
    /// SpaceIds are probe-only values, no storage is passed = **never write to Git/DB**.
    #[cfg(debug_assertions)]
    pub fn debug_seed_control(&mut self, cx: &mut Context<Self>) {
        let Some(base) = self.project_sessions.projects.first() else {
            return;
        };
        let host = base.worktree.host().clone();
        let root = base.worktree.root().to_path_buf();
        let base_color = base.color;
        let scenarios: [(&str, &str, TaskPhase, u8, Option<&str>); 5] = [
            ("Auth refactor", "task/auth", TaskPhase::Working, 0, None),
            ("Bug #412", "task/fix-412", TaskPhase::Blocked, 1, None),
            (
                "LP wording",
                "task/lp-copy",
                TaskPhase::MergeReady,
                2,
                Some("Conflict Radar: clean — hero section ja/en"),
            ),
            (
                "Dependency update",
                "task/deps",
                TaskPhase::Failed,
                3,
                Some("cargo check failed (2) — notify 8.2 API change"),
            ),
            ("Research", "task/research", TaskPhase::Planned, 4, None),
        ];
        for (title, branch, phase, style, summary) in scenarios {
            let Ok(worktree) = Worktree::with_host(host.clone(), &root) else {
                continue;
            };
            let color = base_color; // color model: Tasks inherit the repository color (thread color identifies the ACP)
            let worktree = Rc::new(worktree);
            let name = SharedString::from(title.to_string());
            let mut task_space = TaskSpace::for_worktree(&worktree, Some(branch));
            task_space.id = SpaceId(format!("probe-{branch}"));
            task_space.title = SharedString::from(title.to_string());
            task_space.phase = phase;
            task_space.result_summary = summary.map(SharedString::from);
            let seed = SessionSeed {
                task_space: &task_space,
                name: &name,
                color,
                worktree: &worktree,
            };
            let session = Self::create_project_session(
                Some(seed),
                self.theme.clone(),
                self.explorer_mode(cx),
                None,
                cx,
            );
            let news_color = color;
            self.project_sessions.projects.push(ProjectSlot {
                task_space,
                name,
                branch: Some(branch.to_string()),
                color,
                identity_color: None,
                worktree,
                explorer: ExplorerProject::default(),
                open_files: Vec::new(),
                active_file: 0,
                pinned_files: Vec::new(),
                icon: None,
                icon_image: None,
                worktree_branch: Some(branch.to_string()),
                session,
            });
            let index = self.project_sessions.projects.len() - 1;
            self.project_sessions.projects[index]
                .session
                .agent_panel
                .update(cx, |panel, cx| panel.debug_set_state(style, cx));
            // Also add demo rows to news using the same mapping as real transitions (silent for Planned/Working).
            if matches!(
                phase,
                TaskPhase::Blocked | TaskPhase::MergeReady | TaskPhase::Failed
            ) {
                let digest = match style {
                    1 => Some("shell: may I run cargo publish?"),
                    _ => summary,
                };
                let (kind, text) = Self::news_text_for_phase(phase, digest);
                self.push_news(
                    kind,
                    news_color,
                    SharedString::from(title.to_string()),
                    text,
                    None,
                );
            }
        }
        self.chrome.fleet_mode = true;
        // Paint verification of the supervisor bar's ✳ wrap-up (real generation is a oneshot; this is for appearance only).
        self.control_summary = Some(SharedString::from(
            "Bug #412 publish approval comes first — deps failure is independent, LP wording is ready to integrate with radar clean",
        ));
        self.ensure_fleet_clock(cx);
        cx.notify();
    }

    /// Development: show the worktree deletion confirmation dialog (2026-07-27). **Make git actually count** so
    /// "N uncommitted files / N unmerged commits" reflects the real repository at that moment.
    /// Passing `branch` makes it look like branch deletion. It does not perform deletion (a human must press).
    #[cfg(debug_assertions)]
    pub fn debug_worktree_delete(
        &mut self,
        mode: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A rail index can be given as in `worktree:2` (default is active).
        // Target a slot with dirty / unmerged commits to capture the "something will be lost" display.
        let (mode, index) = match mode.split_once(':') {
            Some((mode, index)) => (mode, index.parse().unwrap_or(self.project_sessions.active)),
            None => (mode, self.project_sessions.active),
        };
        // To capture the route even when the target is not a linked worktree, satisfy only the condition for showing the delete row.
        if let Some(slot) = self.project_sessions.projects.get_mut(index) {
            if slot.worktree_branch.is_none() {
                slot.worktree_branch = Some("task/probe".to_string());
            }
        }
        self.request_worktree_delete(index, mode == "branch", window, cx);
    }

    /// Development: verify fleet cleanup UI offscreen (2026-07-27).
    /// `menu` = open cell 0's ⋯ menu / `terminal` = switch the lower section to a terminal tab /
    /// `tall` = lower section 320px high (same as after a drag) / `close-all` = × every cell and show the remaining count.
    /// Screen composition (`;`-separated): `graph` / `formation` / `task:<n>` (nth Task excluding integration target, 1-based) /
    /// `side:<diff|terminal|files>` (that Task card's side pane; diff = change review) / `columns:<n>` / `pin` / `captain` /
    /// `filter:<word>` / `select:<n>` (O21) / `creating` (O20 in-progress row) / `interrupted` (R09 interrupted row) /
    /// `compare:<n>` (O23) / `recommend[:allow|deny|ask_human]` (Captain recommendation on a pending card, §5.5) /
    /// `integrate` (press "Integrate" on the selected Task) / `fleet` (enter Fleet).
    /// **Calling the same entry points instead of real clicks** lets us mechanically verify the whole route (open → run).
    #[cfg(debug_assertions)]
    pub fn debug_fleet_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Run in order separated by `;` (compose a screen in one launch, e.g. `graph;task:1;side:diff`).
        if command.contains(';') {
            for part in command.split(';').filter(|part| !part.is_empty()) {
                self.debug_fleet_probe(part, window, cx);
            }
            return;
        }
        let (command, argument) = command.split_once(':').unwrap_or((command, ""));
        match command {
            // Open/close the bridge fleet graph (choose the view with `MYCODER_GRAPH=hub|tree|card`).
            "formation" => self.toggle_formation(window, cx),
            // Select the nth Task (excluding integration target, 1-based) as the stage selection.
            "task" => {
                let wanted = argument.parse::<usize>().unwrap_or(1).max(1);
                let target = self
                    .project_sessions
                    .projects
                    .iter()
                    .enumerate()
                    .filter(|(_, slot)| !slot.task_space.is_integration())
                    .nth(wanted - 1)
                    .map(|(index, _)| index);
                if let Some(index) = target {
                    self.switch_project(index, window, cx);
                }
            }
            // Open the selected Task's side pane (diff / terminal / files; anything else closes it).
            "side" => {
                let index = self.project_sessions.active;
                let space = self.project_sessions.projects[index].task_space.id.clone();
                match argument {
                    "diff" => {
                        self.refresh_git_status_for(index, cx);
                        self.set_stage_side(index, Some(FleetPane::Diff { space }), cx);
                    }
                    "files" => self.set_stage_side(index, Some(FleetPane::Editor { space }), cx),
                    "terminal" => self.add_terminal_to_selected_task(cx),
                    _ => self.set_stage_side(index, None, cx),
                }
            }
            "columns" => {
                self.chrome.stage_columns = argument.parse::<usize>().unwrap_or(1).clamp(1, 3);
                cx.notify();
            }
            "pin" => {
                let index = self.project_sessions.active;
                let space = self.project_sessions.projects[index].task_space.id.clone();
                self.toggle_stage_pin(space, cx);
            }
            "captain" => self.focus_captain(&FocusCaptain, window, cx),
            // Seed Captain's conversation with samples (human utterance, gray ledger-notice card, adjudication body) and tokens
            // (appearance of the cards in FLEET §3.6 and the Captain bar tokens in §5.6; not sent to the agent).
            // Only when appointed (write `"captain_agent"` in settings.json to capture).
            "captain-transcript" => {
                let Some(integration) = self
                    .fleet_repository_key()
                    .and_then(|key| self.captain_integration_index(&key))
                else {
                    eprintln!("FLEET_PROBE: integration target is not open");
                    return;
                };
                let Some((panel, thread)) = self.ensure_captain_thread(integration, cx) else {
                    eprintln!("FLEET_PROBE: no Captain appointed (captain_agent in settings.json)");
                    return;
                };
                let source = i18n::t!("captain.ledger_source");
                panel.update(cx, |panel, cx| {
                    panel.debug_seed_auto_prompts(thread, &source, cx)
                });
            }
            // Seed one Captain proposal into needs-attention (appearance of the FLEET §5.5 card; not written to DB).
            // `proposal:<n>` sets the number of rows (default 2; the second row has the marker removed).
            "proposal" => {
                let rows = argument
                    .parse::<usize>()
                    .unwrap_or(2)
                    .clamp(1, MAX_PROPOSED_TASKS);
                let Some(integration) = self
                    .project_sessions
                    .projects
                    .iter()
                    .position(|slot| slot.task_space.is_integration())
                else {
                    return;
                };
                let samples = [
                    (
                        "replace with rope",
                        "Replace buffer with rope and make undo Transaction-based",
                        "cargo test -p editor_core passes",
                        Some("crates/editor_core"),
                        Some("Claude Code"),
                    ),
                    (
                        "README typo",
                        "Fix Calcurator to Calculator",
                        "grep finds 0 occurrences of Calcurator",
                        Some("README.md"),
                        Some("Codex"),
                    ),
                    (
                        "add division",
                        "Add divide to calc.py (raise ValueError on division by zero)",
                        "pytest passes",
                        None,
                        None,
                    ),
                ];
                let tasks: Vec<ProposedTask> = samples
                    .iter()
                    .cycle()
                    .take(rows)
                    .map(|(title, goal, done_when, scope, agent)| ProposedTask {
                        title: title.to_string(),
                        goal: goal.to_string(),
                        done_when: done_when.to_string(),
                        scope: scope.map(str::to_string),
                        agent: agent.map(str::to_string),
                    })
                    .collect();
                let mut selected = vec![true; tasks.len()];
                if let Some(second) = selected.get_mut(1) {
                    *second = false;
                }
                let slot = &self.project_sessions.projects[integration];
                let record = storage::CaptainProposalRecord {
                    id: new_proposal_id(),
                    repository_id: slot.repository_key().to_string(),
                    root: slot.worktree.root().to_path_buf(),
                    note: Some(
                        "Implementation and tests are bundled in one. README does not overlap, so it is separate."
                            .to_string(),
                    ),
                    tasks: serde_json::to_string(&tasks).unwrap_or_default(),
                    status: storage::ProposalStatus::Pending,
                    outcome: None,
                    created_at: 0,
                    resolved_at: None,
                };
                self.add_captain_proposal(
                    super::captain_proposals::CaptainProposal {
                        record,
                        tasks,
                        selected,
                    },
                    cx,
                );
            }
            // Seed a Captain recommendation into the first pending Task (✳ row of the FLEET §5.5 needs-attention card; not in DB).
            // `recommend:allow|deny|ask_human` (default deny matches CONTROL_PROBE's `cargo publish` scenario).
            "recommend" => self.debug_seed_captain_recommendation(argument, cx),
            // Give the first Task a ⚑ ownership badge (appearance of a Task created by approving a proposal).
            "origin" => {
                if let Some(slot) = self
                    .project_sessions
                    .projects
                    .iter_mut()
                    .find(|slot| !slot.task_space.is_integration())
                {
                    slot.task_space.captain_origin = true;
                    cx.notify();
                }
            }
            // Return from Fleet to Editor (same route as titlebar `Editor`). Capture the left column after returning.
            "editor" => {
                if self.chrome.fleet_mode {
                    self.toggle_fleet_mode(&ToggleFleet, window, cx);
                }
            }
            // Enter Fleet from Editor (same as ⌘⇧M). Use this with real worktree Tasks instead of CONTROL_PROBE's pseudo Tasks
            // when capturing (2026-10-03).
            "fleet" => {
                if !self.chrome.fleet_mode {
                    self.toggle_fleet_mode(&ToggleFleet, window, cx);
                }
            }
            // Press the rail's "AI thread list" (left column herd ⇄ explorer).
            "threads" => self.toggle_herd_sidebar(cx),
            // Put a word into the Fleet sidebar filter field (O21; the field appears only with 6+ Tasks or a query).
            "filter" => {
                let query = argument.to_string();
                self.chrome
                    .fleet_filter
                    .update(cx, |filter, cx| filter.set_plain_text(&query, cx));
            }
            // Add the nth Task (excluding integration target, 1-based) to the multi-selection (same as ⌘-click, O21).
            // `select:1;select:3` shows the selection band.
            "select" => {
                let wanted = argument.parse::<usize>().unwrap_or(1).max(1);
                let space = self
                    .project_sessions
                    .projects
                    .iter()
                    .filter(|slot| !slot.task_space.is_integration())
                    .nth(wanted - 1)
                    .map(|slot| slot.task_space.id.clone());
                if let Some(space) = space {
                    self.toggle_fleet_selection(space, cx);
                }
            }
            // Adopt the first external worktree (O21) via the same entry point as the sidebar's "Adopt" (`adopt_worktree`).
            // The sidebar list is read in the background, so ask git directly here.
            "adopt" => {
                let Some(key) = self.fleet_repository_key() else {
                    return;
                };
                let Some(index) = self.integration_slot_for(&key) else {
                    return;
                };
                let canonical =
                    |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                let slot = &self.project_sessions.projects[index];
                let host = slot.worktree.host().clone();
                let root = slot.worktree.root().to_path_buf();
                let rail: Vec<PathBuf> = self
                    .project_sessions
                    .projects
                    .iter()
                    .map(|slot| canonical(slot.worktree.root()))
                    .collect();
                let external = project::git_worktrees_on(host.as_ref(), &root)
                    .into_iter()
                    .skip(1)
                    .find(|worktree| !rail.contains(&canonical(&worktree.path)));
                if let Some(worktree) = external {
                    self.adopt_worktree(worktree.path, worktree.branch, None, cx);
                }
            }
            // Press "Integrate" on the selected Task (next step, same entry point as the needs-attention card). Set phase to
            // merge_ready first, then press = capture the refusal and the success with local changes in the integration target (2026-10-03; runs a real git merge).
            "integrate" => {
                let index = self.project_sessions.active;
                let slot = &mut self.project_sessions.projects[index];
                if slot.task_space.is_integration() {
                    eprintln!("FLEET_PROBE: integration target is selected (select a Task with task:<n> first)");
                    return;
                }
                slot.task_space.phase = TaskPhase::MergeReady;
                let space = slot.task_space.id.clone();
                self.integrate_task(space, cx);
            }
            // Seed the + Task creation row stage by stage (O20; no worktree created).
            "creating" => self.debug_seed_task_creations(cx),
            // Seed the Captain proposal's interrupted row stage by stage (ended mid-way in a previous launch; R09, not in DB).
            "interrupted" => self.debug_seed_interrupted_rows(cx),
            // Compare side by side (O23): stage the first n Tasks (2–3) and open each card's "Changes"
            // (same `show_fanout_on_stage` as when fan-out finishes).
            "compare" => {
                let count = argument.parse::<usize>().unwrap_or(2).clamp(2, 3);
                let targets: Vec<(usize, SpaceId)> = self
                    .project_sessions
                    .projects
                    .iter()
                    .enumerate()
                    .filter(|(_, slot)| !slot.task_space.is_integration())
                    .take(count)
                    .map(|(index, slot)| (index, slot.task_space.id.clone()))
                    .collect();
                self.seed_fleet_cells(cx);
                self.show_fanout_on_stage(
                    targets.iter().map(|(_, space)| space.clone()).collect(),
                    cx,
                );
                for (index, space) in targets {
                    self.set_stage_side(index, Some(FleetPane::Diff { space }), cx);
                }
            }
            "menu" => self.open_fleet_cell_menu(0, point(px(760.), px(210.)), cx),
            // Expand cell 0 and begin renaming the header title (input appears at the Cell site, no double-paint with herd).
            "rename" => {
                self.seed_fleet_cells(cx);
                if let Some(index) = self
                    .project_sessions
                    .projects
                    .iter()
                    .position(|slot| !slot.task_space.is_integration())
                {
                    self.chrome.stage_columns = 1;
                    self.start_task_rename(index, RenameSite::Cell, window, cx);
                }
            }
            // Make the center a grid (lineage graph surface) and seed Task cells. CONTROL_PROBE's 5 slots line up in
            // cell headers (for rename double-click / 🗑 deletion paint verification). Also show herd on the left.
            "graph" => {
                self.chrome.show_left = true;
                self.chrome.show_herd = true;
                self.seed_fleet_cells(cx);
                cx.notify();
            }
            // Expand one cell (capture cell header at maximum size = rename double-click / 🗑 confirmation).
            "maximize" => {
                self.seed_fleet_cells(cx);
                self.chrome.stage_columns = 1;
                cx.notify();
            }
            "terminal" => self.set_fleet_bottom_view(FleetBottomView::Terminal, cx),
            "tall" => {
                self.chrome.bottom_height = 320.0;
                cx.notify();
            }
            // Mechanically verify a cell does not come back after × (a fix for re-seeding).
            "close-all" => {
                while !self.chrome.fleet_cells.is_empty() {
                    self.close_fleet_cell(0, cx);
                }
                println!(
                    "fleet: cells after close-all = {}",
                    self.chrome.fleet_cells.len()
                );
            }
            // Open a diff from a Task's changes (same entry point, passing `TaskSpace::diff_base`).
            // In `task-diff:<repo-relative path>@<rev>`, rev overrides the pseudo Task's base
            // (CONTROL_PROBE's pseudo Task has HEAD at open time as base, so to capture committed changes you must
            // reset to the commit from when the Task was cut).
            other if other.starts_with("task-diff:") => {
                let spec = &other["task-diff:".len()..];
                let (relative, rev) = match spec.split_once('@') {
                    Some((relative, rev)) => (relative, Some(rev)),
                    None => (spec, None),
                };
                let Some(index) = self
                    .project_sessions
                    .projects
                    .iter()
                    .position(|slot| !slot.task_space.is_integration())
                else {
                    eprintln!("FLEET_PROBE: no Task (use with MYCODER_CONTROL_PROBE=1)");
                    return;
                };
                let slot = &mut self.project_sessions.projects[index];
                if let Some(rev) = rev {
                    slot.task_space.base_oid = Some(rev.to_string());
                }
                let path = slot.worktree.root().join(relative);
                let base = slot.task_space.diff_base();
                self.switch_project(index, window, cx);
                self.open_diff_tab_for(path, None, base, window, cx);
            }
            other => eprintln!("FLEET_PROBE: unknown command {other}"),
        }
    }

    /// Development: verify the source-control panel offscreen (`MYCODER_GIT_PROBE`, `;`-separated commands run in order).
    ///
    /// `open` = open the panel / `row:<n>` = open a diff via the same entry point as clicking the nth unstaged change /
    /// `type:<text>` = enter text into the message field (same `insert_text` as the second half of a paste. Do not touch
    /// the real clipboard — the ⌘V route is covered by gpui tests) / `commit` = same entry point as ⌘⏎ /
    /// `details` = same entry point as pressing "Full text ›" on the last toast.
    #[cfg(debug_assertions)]
    pub fn debug_git_probe(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        match name {
            "open" => {
                if !self.git_panel_open(cx) {
                    self.toggle_git_panel(&ToggleGitPanel, window, cx);
                }
            }
            "row" => {
                let index = argument.parse::<usize>().unwrap_or(0);
                let path = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .and_then(|snapshot| {
                        snapshot
                            .changes
                            .iter()
                            .filter(|change| change.unstaged.is_some())
                            .nth(index)
                            .map(|change| change.path.clone())
                    });
                match path {
                    Some(path) => {
                        let target = self.session_target();
                        self.queue_shell_effect(ShellEffect::OpenGitDiff { target, path });
                    }
                    None => eprintln!("GIT_PROBE: no change row {index}"),
                }
            }
            "type" => {
                self.focus_git_input(window, cx);
                let editor = self.active_session_mut().git_panel.read(cx).message.clone();
                editor.update(cx, |editor, cx| editor.insert_text(argument, cx));
            }
            "commit" => self.submit_git_input(window, cx),
            "select-lines" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.diff_selection = Some((2, 4));
                cx.notify();
            }),
            "text-select" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.text_selection = Some(git_ui::TextSelection {
                    anchor: git_ui::TextPosition {
                        file: 0,
                        hunk: 0,
                        line: 0,
                        offset: 3,
                    },
                    cursor: git_ui::TextPosition {
                        file: 0,
                        hunk: 0,
                        line: 1,
                        offset: 5,
                    },
                });
                cx.notify();
            }),
            "image-blend" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.image_blend = true;
                cx.notify();
            }),
            "find" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.diff_find_open = true;
                panel.diff_find = argument.to_string();
                panel.recompute_diff_matches(cx);
                cx.notify();
            }),
            "split" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.split_diff = true;
                cx.notify();
            }),
            "remote" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.remote_menu = true;
                cx.notify();
            }),
            "shelf" => {
                let first = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .and_then(|snapshot| snapshot.shelf.first().map(|entry| entry.name.clone()));
                self.active_session_mut().git_panel.update(cx, |panel, cx| {
                    panel.stash_view = git_ui::StashView::Shelf;
                    panel.selected_shelf = first.clone();
                    if let (Some(name), Some(host), Some(root)) =
                        (first, panel.host.clone(), panel.root.clone())
                    {
                        panel.service.update(cx, |service, cx| {
                            service.load_shelf_patch(host, root, name, cx);
                        });
                    }
                    cx.notify();
                });
            }
            "rebase" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.start_interactive_rebase(argument.to_string(), cx)
            }),
            "menu" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                let path = panel.selected_change.clone().unwrap_or_default();
                panel.change_menu = Some(git_ui::ChangeContextMenu {
                    position: gpui::point(gpui::px(500.), gpui::px(420.)),
                    path,
                    staged: false,
                    untracked: false,
                    kind: StatusKind::Modified,
                });
                cx.notify();
            }),
            "worktree-sync" => {
                let target = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .and_then(|snapshot| snapshot.worktrees.get(1).map(|entry| entry.path.clone()));
                if let Some(target) = target {
                    self.active_session_mut().git_panel.update(cx, |panel, cx| {
                        panel.selected_worktree = Some(target.clone());
                        panel.start_worktree_sync(target, cx);
                    });
                }
            }
            "file-history" => self
                .active_session_mut()
                .git_panel
                .update(cx, |panel, cx| panel.toggle_file_history(cx)),
            "pin" => {
                let name = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .and_then(|snapshot| {
                        snapshot.branches.first().map(|branch| branch.name.clone())
                    });
                if let Some(name) = name {
                    self.active_session_mut()
                        .git_panel
                        .update(cx, |panel, cx| panel.toggle_favorite(name, cx));
                }
            }
            "tag" => {
                let oid = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .and_then(|snapshot| snapshot.history.first().map(|commit| commit.oid.clone()));
                if let Some(oid) = oid {
                    self.active_session_mut()
                        .git_panel
                        .update(cx, |panel, cx| panel.start_tag(oid, window, cx));
                }
            }
            "resolve" => self
                .active_session_mut()
                .git_panel
                .update(cx, |panel, cx| panel.toggle_conflict(cx)),
            "blame" => self
                .active_session_mut()
                .git_panel
                .update(cx, |panel, cx| panel.toggle_blame(cx)),
            "dock" => self.active_session_mut().git_panel.update(cx, |panel, cx| {
                panel.detail_below = argument == "below";
                cx.notify();
            }),
            "multi" => {
                let oids: Vec<String> = self
                    .active_session_mut()
                    .git_panel
                    .read(cx)
                    .snapshot(cx)
                    .map(|snapshot| {
                        snapshot
                            .history
                            .iter()
                            .take(3)
                            .map(|commit| commit.oid.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                self.active_session_mut().git_panel.update(cx, |panel, cx| {
                    panel.selected_commits = oids.clone();
                    panel.selected_commit = None;
                    if let (Some(host), Some(root)) = (panel.host.clone(), panel.root.clone()) {
                        panel.service.update(cx, |service, cx| {
                            service.load_batch_patch(host, root, oids, cx);
                        });
                    }
                    cx.notify();
                });
            }
            "section" => {
                let section = match argument {
                    "history" => git_ui::GitSection::History,
                    "branches" => git_ui::GitSection::Branches,
                    "worktrees" => git_ui::GitSection::Worktrees,
                    "stashes" => git_ui::GitSection::Stashes,
                    "remotes" => git_ui::GitSection::Remotes,
                    _ => git_ui::GitSection::Changes,
                };
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.set_section(section, cx));
            }
            "details" => self.debug_open_last_toast_details(window, cx),
            other => eprintln!("GIT_PROBE: unknown command {other}"),
        }
        cx.notify();
    }

    /// Development: verify change review offscreen (`MYCODER_REVIEW_PROBE`, `;`-separated commands run in order).
    ///
    /// `open` = same entry point as palette "Git: Review Changes" / `expand` = open the first fold one level /
    /// `menu` = open the comparison-base menu /
    /// `head` = set base to HEAD / `branch:<name>` / `commit:<rev>` / `ws` = toggle ignoring whitespace /
    /// `reload` = reload (↻) / `close` = close the change-review tab via the same entry point as × and show the moment of
    /// closing (R02, cancel loading) / `state` = print base, file count, loading state and number of fully read
    /// files (without starting loading to see the post-close state as-is). Targets the active session's change review
    /// (same in Fleet).
    #[cfg(debug_assertions)]
    pub fn debug_review_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        let index = self.project_sessions.active;
        match name {
            "open" => {
                self.open_review_tab(&OpenReview, window, cx);
                return;
            }
            "close" => {
                match self
                    .active_session_mut()
                    .editor_area
                    .tabs
                    .iter()
                    .position(EditorTab::is_review)
                {
                    Some(tab) => self.close_tab_at(tab, window, cx),
                    None => eprintln!("REVIEW_PROBE: no change-review tab"),
                }
                // The moment of closing (if the following `state` does not move, loading has stopped).
                self.debug_print_review_state(index, "closed", cx);
                return;
            }
            "state" => {
                self.debug_print_review_state(index, "state", cx);
                return;
            }
            _ => {}
        }
        let Some(review) = self.activate_review(index, cx) else {
            eprintln!("REVIEW_PROBE: session has no change review");
            return;
        };
        // Note: `select:<path>:<new line>` / `select-old:<path>:<old line>` / `extend(-old):<path>:<line>` /
        // `comment` (open the input) / `type:<body>` / `save` / `tray` (list) / `send` (destination menu).
        let line_argument = || {
            let (path, line) = argument.rsplit_once(':')?;
            Some((path.to_string(), line.parse::<u32>().ok()?))
        };
        match name {
            "select" | "select-old" | "extend" | "extend-old" => {
                let Some((path, line)) = line_argument() else {
                    eprintln!("REVIEW_PROBE: {command} expects <path>:<line>");
                    return;
                };
                let side = if name.ends_with("-old") {
                    review_view::NoteSide::Old
                } else {
                    review_view::NoteSide::New
                };
                let found = review.update(cx, |review, cx| {
                    review.select_line(&path, side, line, name.starts_with("extend"), cx)
                });
                if !found {
                    eprintln!("REVIEW_PROBE: line not found {argument}");
                }
                return;
            }
            "comment" => {
                review.update(cx, |review, cx| review.open_draft(window, cx));
                return;
            }
            "save" => {
                review.update(cx, |review, cx| review.save_draft(window, cx));
                return;
            }
            _ => {}
        }
        review.update(cx, |review, cx| match name {
            "type" => review.set_draft_text(argument, cx),
            "tray" => review.toggle_tray(cx),
            "send" => review.request_send(false, cx),
            "expand" => review.expand_first_fold(cx),
            "menu" => review.toggle_base_menu(cx),
            "head" => review.select_base(project::review::ReviewBase::Head, cx),
            "branch" => review.select_base(
                project::review::ReviewBase::Branch(argument.to_string()),
                cx,
            ),
            "commit" => review.select_base(
                project::review::ReviewBase::Commit(argument.to_string()),
                cx,
            ),
            "ws" => {
                let ignore = !review.ignores_whitespace();
                review.set_ignore_whitespace(ignore, cx);
            }
            "reload" => review.reload(cx),
            other => eprintln!("REVIEW_PROBE: unknown command {other}"),
        });
    }

    /// Print a change review's base, file count, loading state and number of fully read files (REVIEW_PROBE's
    /// `state` / `close`. Does not start loading).
    #[cfg(debug_assertions)]
    fn debug_print_review_state(&self, index: usize, label: &str, cx: &App) {
        let Some(review) = self
            .project_sessions
            .session(index)
            .and_then(|session| session.review.as_ref())
        else {
            eprintln!("REVIEW_PROBE: session has no change review");
            return;
        };
        let review = review.read(cx);
        let (load, highlighted, files) = review.load_progress();
        println!(
            "review({label}): base={:?} oid={:?} files={} load={load} syntax={highlighted}/{files}",
            review.base(),
            review.base_oid(),
            review.file_count()
        );
    }

    /// Development: verify explorer and search behavior offscreen (`MYCODER_EXPLORER_PROBE`,
    /// `;`-separated commands run in order; paths are project-relative).
    ///
    /// `expand:<dir>` = open a folder / `scroll:<n>` = scroll the tree to line n (verify virtualization) /
    /// `rename:<path>:<new name>` / `newfile:<dir>:<name>` / `duplicate:<path>` /
    /// `trash:<path>` (**goes to the real trash**; follow with `undo` to restore) / `undo` = equivalent to ⌘Z /
    /// `menu:<path>` = right-click menu / `blank_menu[:<dir>[:bottom]]` = right-click menu on blank space
    /// (default root, `bottom` near the window bottom) /
    /// `discard:<path>` = confirm discarding changes /
    /// `search:<dir>:<query>` = search inside a folder / `open:<path>` / `finder` = ⌘P /
    /// `finder_query:<word>` / `finder_confirm` = ⌘P's ⏎.
    #[cfg(debug_assertions)]
    pub fn debug_explorer_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        let (argument, value) = argument.split_once(':').unwrap_or((argument, ""));
        let Some(root) = self
            .active_worktree()
            .map(|worktree| worktree.root().to_path_buf())
        else {
            return;
        };
        let target = if argument.is_empty() {
            root.clone()
        } else {
            root.join(argument)
        };
        match name {
            "expand" => {
                let active = self.project_sessions.active;
                if let Some(slot) = self.project_sessions.slot_mut(active) {
                    slot.explorer.expanded.insert(target);
                }
                self.refresh_active_explorer(cx);
            }
            "scroll" => {
                let index = argument.parse::<usize>().unwrap_or(0);
                self.chrome
                    .explorer_scroll
                    .scroll_to_item(index, gpui::ScrollStrategy::Top);
            }
            "rename" | "newfile" => {
                let kind = if name == "rename" {
                    NamingKind::Rename
                } else {
                    NamingKind::NewFile
                };
                self.start_naming(kind, target, name == "newfile", window, cx);
                let value = value.to_string();
                self.active_session_mut()
                    .explorer
                    .update(cx, |explorer, cx| {
                        explorer.update_naming(|naming| naming.value = value, cx)
                    });
                self.confirm_naming(window, cx);
            }
            // Show the right-click menu at the row's position (appearance check assuming an unscrolled tree).
            "menu" => {
                let is_dir = target.is_dir();
                let row = self
                    .active_slot()
                    .and_then(|slot| slot.explorer.rows.iter().position(|row| row.path == target))
                    .unwrap_or(0);
                let position = gpui::point(
                    px(RAIL_WIDTH + 140.),
                    px(TITLEBAR_HEIGHT + 28. + (row as f32 + 1.) * ROW_HEIGHT),
                );
                self.show_context_menu(target, is_dir, position, cx);
            }
            // Blank-space right-click menu (`blank_menu` = root / `blank_menu:<dir>` = that folder /
            // `blank_menu::bottom` = pressed near the window bottom, to check it is pushed back inside the window).
            "blank_menu" => {
                let y = if value == "bottom" {
                    window.viewport_size().height - px(60.)
                } else {
                    px(TITLEBAR_HEIGHT + 120.)
                };
                self.show_background_menu(target, gpui::point(px(RAIL_WIDTH + 140.), y), cx);
            }
            "discard" => {
                let status = self
                    .active_session_mut()
                    .repository
                    .status
                    .get(&target)
                    .copied()
                    .unwrap_or(StatusKind::Modified);
                self.ask_discard(target, status, cx);
            }
            // Press "Discard" in the confirmation (untracked files **go to the real trash**; follow with `undo`).
            "confirm_discard" => self.confirm_discard(window, cx),
            // Search inside a folder (`search:<dir>:<query>`, query may be omitted).
            "search" => {
                self.open_folder_search(target, window, cx);
                if let (Some(panel), false) = (
                    self.active_session_mut().search_panel.clone(),
                    value.is_empty(),
                ) {
                    let query = value.to_string();
                    panel.update(cx, |panel, cx| panel.set_query(query, cx));
                }
            }
            "open" => self.open_file(target, window, cx),
            // ⌘P (`finder` → wait for enumeration → `finder_query:<word>` → `finder_confirm` = ⏎).
            "finder" => self.open_file_finder(&FileFinder, window, cx),
            "finder_query" => self.set_picker_query(argument, cx),
            "finder_confirm" => {
                if let Some(picker) = self.overlays.picker.clone() {
                    picker.update(cx, |picker, cx| picker.confirm_selected(cx));
                }
            }
            "duplicate" => self.duplicate_entry(target, cx),
            "trash" => self.trash_entry(target, window, cx),
            "undo" => {
                self.focus_explorer(window, cx);
                self.undo_file_operation(&UndoFileOperation, window, cx);
            }
            other => eprintln!("EXPLORER_PROBE: unknown command {other}"),
        }
        cx.notify();
    }

    /// Development: verify Chat mode offscreen (`MYCODER_CHAT_PROBE`, `;`-separated commands run in order).
    ///
    /// `open` = go to Chat / `seed` = sample conversation and artifacts (no agent started) / `history` = past
    /// chat rows / `edit:<text>` = rewrite an artifact (emit the same signal as production) / `pick` = open a past chat / `send:<text>` = **send to a real agent** / `search:<word>` / `menu` / `delete` /
    /// `settings:<page>` / `settings-add:<word>` = settings' "Add agent" /
    /// `settings-connection:<preset id>` = settings' "Add connection" / `settings-open:<id>` = open a row on the AI
    /// agent page /
    /// `settings-theme-save:<name>` = open appearance's "Save as my theme" / `settings-theme-submit` = press save / `find:<word>` /
    /// `source` = switch the right pane to source / `editor` = leave Chat / `peek:<n>` = open the thread of the nth
    /// project's Editor on the right.
    #[cfg(debug_assertions)]
    pub fn debug_chat_probe(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        match name {
            "open" => self.set_chat_mode(true, window, cx),
            "editor" => self.set_chat_mode(false, window, cx),
            // Open an Editor thread on the right (`peek:<project number>`, default 0 = first thread).
            "peek" => {
                self.set_chat_mode(true, window, cx);
                let index = argument.parse::<usize>().unwrap_or(0);
                if let Some(session) = self.project_sessions.session(index) {
                    let panel = session.agent_panel.clone();
                    self.open_chat_peek(panel, 0, window, cx);
                }
            }
            "seed" => {
                self.set_chat_mode(true, window, cx);
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_seed_chat(cx));
                }
            }
            // Open the first row of the list (an unopened past chat) = the resume entry point after restart.
            "pick" => {
                self.set_chat_mode(true, window, cx);
                let id = self.chat_panel().and_then(|panel| {
                    panel
                        .read(cx)
                        .chat_rows()
                        .iter()
                        .find(|row| row.activity.is_none() && !row.active)
                        .map(|row| row.id.clone())
                });
                if let (Some(panel), Some(id)) = (self.chat_panel(), id) {
                    panel.update(cx, |panel, cx| panel.open_chat(&id, cx));
                }
            }
            "attach" => {
                let path = PathBuf::from(argument);
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_attach(&path, cx));
                }
            }
            "approve" => {
                let kind = argument.to_string();
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_answer_permission(&kind, cx));
                }
            }
            "rollback" => {
                let which = argument.to_string();
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_restore_checkpoint(&which, cx));
                }
            }
            "paste-image" => {
                self.set_chat_mode(true, window, cx);
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_paste_image(window, cx));
                }
            }
            "edit" => {
                let marker = argument.to_string();
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_edit_artifact(&marker, cx));
                }
            }
            "history" => {
                if let Some(panel) = self.chat_panel() {
                    panel.update(cx, |panel, cx| panel.debug_seed_chat_history(cx));
                }
            }
            "send" => {
                self.set_chat_mode(true, window, cx);
                if let Some(panel) = self.chat_panel() {
                    let prompt = argument.to_string();
                    panel.update(cx, |panel, cx| panel.send_prompt_text(prompt, cx));
                }
            }
            "search" => {
                let query = argument.to_string();
                self.chrome
                    .chat_search
                    .update(cx, |editor, cx| editor.set_plain_text(&query, cx));
                self.sync_chat_search(cx);
            }
            "menu" => {
                let id = self
                    .chat_panel()
                    .and_then(|panel| panel.read(cx).chat_rows().first().map(|row| row.id.clone()));
                if let Some(id) = id {
                    self.chrome.chat_menu = Some(chat_view::ChatMenuState {
                        id,
                        position: point(px(150.), px(210.)),
                    });
                }
            }
            "delete" => {
                self.chrome.chat_menu = None;
                self.chrome.chat_delete_confirm = self
                    .chat_panel()
                    .and_then(|panel| panel.read(cx).active_chat_id());
            }
            // Open settings' "Add agent" and enter a search word (capture H2's appearance; empty = all entries).
            "settings-add" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| {
                    view.debug_open_add_agent(argument, window, cx)
                });
            }
            // Open settings' "Add connection" with a preset selected (capture issue #38 H3's appearance).
            "settings-connection" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| {
                    view.debug_open_connection_editor(argument, window, cx)
                });
            }
            // On the appearance page open the name input for "Save as my theme" (`settings-theme-save:<name>`).
            "settings-theme-save" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| {
                    view.debug_open_theme_save(argument, window, cx)
                });
            }
            // Press "Save" in the name input (capture the reason on duplicate names and the chip after saving).
            "settings-theme-submit" => {
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_submit_theme_save(cx));
            }
            // Run a command in a terminal via the same route as settings' "Install" / "Login" (`settings-run:<command>`).
            "settings-run" => {
                self.open_command_terminal(
                    argument,
                    &i18n::t!("settings.agent_terminal_setup"),
                    window,
                    cx,
                );
            }
            // Press "Install" on the AI agent page (`settings-install:codex`, installs in background then logs in).
            "settings-install" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_start_agent_setup(argument, cx));
            }
            // Press "Login" on the AI agent page (`settings-login:claude`, logs in in the background).
            "settings-login" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_start_agent_login(argument, cx));
            }
            // Jump to / finish the first-run guide steps (`onboarding:command` / `onboarding:folder` / `onboarding:finish`).
            "onboarding" => {
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_onboarding(argument, cx));
            }
            // Open a row on the AI agent page (`settings-open:codex`, closes if empty).
            "settings-open" => {
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_expand_agent(argument, cx));
            }
            // Open the settings screen at a given page (capture Chat settings and MCP connectors).
            "settings" => {
                self.set_chat_mode(false, window, cx);
                self.chrome.show_settings = true;
                // Same reread as ⌘, (include the active project in the Skills section listing).
                self.refresh_settings_view(cx);
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_select_page(argument, cx));
            }
            // Open a connector's details (after checking the list; argument is the service name `claude.ai Gmail`).
            "connector" => {
                let view = self.chrome.settings_view.clone();
                view.update(cx, |view, cx| view.debug_open_connector(argument, cx));
            }
            // Search inside the transcript (⌘F).
            "find" => {
                self.set_chat_mode(true, window, cx);
                if let Some(panel) = self.chat_panel() {
                    let query = argument.to_string();
                    panel.update(cx, |panel, cx| {
                        panel.debug_find_in_transcript(&query, window, cx)
                    });
                }
            }
            "source" => {
                if let Some(editor) = self.active_editor() {
                    editor.update(cx, |editor, cx| editor.set_rendered_markdown(false, cx));
                }
            }
            "state" => {
                let rows = self
                    .chat_panel()
                    .map(|panel| panel.read(cx).chat_rows().len())
                    .unwrap_or(0);
                let dir = self
                    .chat_panel()
                    .and_then(|panel| panel.read(cx).active_chat_dir());
                println!(
                    "chat: mode={} rows={rows} tabs={} dir={dir:?}",
                    self.chat_mode(),
                    self.active_session_mut().editor_area.tabs.len()
                );
            }
            other => eprintln!("CHAT_PROBE: unknown command {other}"),
        }
        cx.notify();
    }

    /// Development: drive AI fullscreen (⌘⇧⏎).
    #[cfg(debug_assertions)]
    pub fn debug_agent_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_agent_full_screen(&ToggleAgentFullScreen, window, cx);
    }

    /// Development: open a terminal and fire an event equivalent to clicking a file:line link (verify M13 wiring).
    #[cfg(debug_assertions)]
    pub fn debug_terminal_link(
        &mut self,
        path: String,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_terminal(&ToggleTerminal, window, cx);
        self.active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| dock.emit_open_path(path, line, cx));
    }

    /// Development: drive the bottom-dock terminal offscreen (`MYCODER_TERMINAL_PROBE`, `;`-separated).
    /// `open` = open and focus the bottom-dock terminal. Everything else is passed to the terminal
    /// ([`terminal_view::TerminalView::debug_probe`]: `type:` / `select:` / `find:`, etc.).
    #[cfg(debug_assertions)]
    pub fn debug_terminal_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        if name == "open" {
            self.chrome.show_bottom = true;
            self.focus_active_terminal(window, cx);
        } else if name == "float-open" {
            // The callable-from-anywhere terminal (⌃`): exactly what the action does.
            self.show_floating_terminal(window, cx);
        } else if name == "shells" {
            // The shell picker (same as Settings › Terminal's "Select…", captures the Windows listing).
            self.open_shell_picker(window, cx);
        } else if name == "shell-menu" {
            // The terminal's "▾" (choose a shell and open a new one).
            let dock = self.active_session_mut().terminal_dock.clone();
            self.open_new_terminal_shell_picker(dock, window, cx);
        } else {
            let terminal = self
                .active_session_mut()
                .terminal_dock
                .update(cx, |dock, cx| dock.ensure_active(cx));
            terminal.update(cx, |terminal, cx| {
                terminal.debug_probe(name, argument, window, cx)
            });
        }
        cx.notify();
    }

    /// Development: open a ⌘. tool modal (`MYCODER_TOOL_PROBE`, offscreen render verification of
    /// the modal). `kind` = base64/url/json/jwt/regex/timestamp; `select_line` selects the first
    /// line of the active editor first, so the modal opens with a real prefill.
    #[cfg(debug_assertions)]
    pub fn debug_tool_probe(
        &mut self,
        kind: &str,
        select_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = match kind {
            "url" => ToolKind::Url,
            "json" => ToolKind::Json,
            "jwt" => ToolKind::Jwt,
            "regex" => ToolKind::Regex,
            "timestamp" => ToolKind::Timestamp,
            _ => ToolKind::Base64,
        };
        if select_line {
            if let Some(editor) = self.active_editor() {
                editor.update(cx, |view, cx| {
                    let end = view.buffer().snapshot().line_len_bytes(0);
                    view.select_byte_range(0..end, cx);
                });
            }
        }
        self.open_tool_modal(kind, window, cx);
    }

    /// Development: open the centered quick-tools launcher. If `query` is given, enter it into
    /// the filter (`MYCODER_TOOLS_PROBE`, offscreen render verification of the tile grid).
    #[cfg(debug_assertions)]
    pub fn debug_open_tools_launcher(
        &mut self,
        query: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tools_launcher(window, cx);
        if let Some(query) = query {
            let launcher = self.overlays.tools_launcher.clone();
            if let Some(launcher) = launcher {
                launcher.update(cx, |launcher, cx| {
                    for character in query.chars() {
                        launcher.push_query_char(&character.to_string(), cx);
                    }
                });
            }
        }
    }

    /// Development: open the rail's "＋" launcher (open recent…). If `query` is given, enter it into the input to
    /// filter (`MYCODER_LAUNCHER_PROBE`, offscreen verification of the input and filtering).
    #[cfg(debug_assertions)]
    pub fn debug_open_launcher(
        &mut self,
        query: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_launcher(window, cx);
        if let Some(query) = query {
            self.set_picker_query(query, cx);
        }
    }

    /// Development: open the ⌘O switcher (offscreen verification for M12-12). If `query` is given, open then
    /// filter (capture the destination row lighting up on the rail).
    #[cfg(debug_assertions)]
    pub fn debug_open_switcher(
        &mut self,
        query: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_switcher(&ProjectSwitcher, window, cx);
        if let Some(query) = query {
            self.set_picker_query(query, cx);
        }
    }

    /// Development: open the ⌘P file finder (`MYCODER_FINDER_PROBE`, verification of the new-file action in an
    /// empty project). `confirm` = commit the first candidate when enumeration is done and the picker is open (after 700ms)
    /// (in an empty project, go as far as "New File…" → the naming row).
    #[cfg(debug_assertions)]
    pub fn debug_file_finder_probe(
        &mut self,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_finder(&FileFinder, window, cx);
        if !confirm {
            return;
        }
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(700))
                .await;
            let _ = handle.update(cx, |workspace, _window, cx| {
                if let Some(picker) = workspace.overlays.picker.clone() {
                    picker.update(cx, |picker, cx| picker.confirm_selected(cx));
                }
            });
        })
        .detach();
    }

    /// Development: call the explorer D&D drop handler directly (`MYCODER_DROP_PROBE`).
    /// `"move:<src>:<dir>"` = internal move / `"copy:<absolute src>:<dir>"` = copy from Finder.
    /// src/dir are project-relative (copy's src is absolute); empty dir = root.
    /// The drag gesture itself (drag_over highlight) only appears with a real mouse, so check it on real hardware.
    #[cfg(debug_assertions)]
    pub fn debug_drop_probe(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self
            .active_worktree()
            .map(|worktree| worktree.root().to_path_buf())
        else {
            return;
        };
        let dir_of = |dir: &str| {
            if dir.is_empty() {
                root.clone()
            } else {
                root.join(dir)
            }
        };
        let parts: Vec<&str> = spec.splitn(3, ':').collect();
        match parts[..] {
            ["move", source, dir] => {
                self.move_entry_by_drop(root.join(source), dir_of(dir), window, cx)
            }
            ["copy", source, dir] => {
                self.copy_external_paths_by_drop(&[PathBuf::from(source)], dir_of(dir), cx)
            }
            _ => eprintln!("MYCODER_DROP_PROBE invalid: {spec:?}"),
        }
    }

    /// Development: open ⌘⇧P and filter by query (offscreen verification for M13).
    /// With `confirm`, commit the first candidate = go as far as actually dispatching the action.
    #[cfg(debug_assertions)]
    pub fn debug_palette_probe(
        &mut self,
        query: String,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_command_palette(&CommandPalette, window, cx);
        let Some(picker) = self.overlays.picker.clone() else {
            return;
        };
        if !query.is_empty() {
            self.set_picker_query(&query, cx);
        }
        if confirm {
            picker.update(cx, |picker, cx| picker.confirm_selected(cx));
        }
    }

    /// Development: open the Agents tab's ＋ context picker (`MYCODER_CONTEXT_PICKER=1`, paint verification).
    #[cfg(debug_assertions)]
    pub fn debug_open_context_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.project_sessions.projects[self.project_sessions.active]
            .session
            .agent_panel
            .clone();
        panel.update(cx, |panel, cx| panel.debug_open_context_picker(window, cx));
    }

    /// Development: open the Todo board (offscreen verification for M12-10).
    /// With `MYCODER_TODOS_PLAN=1` also fire ✨Today's Plan; with `MYCODER_TODOS_SEND=<line>` send
    /// that line to AI via ▶ (automated round trip for the acceptance test "a check ticks by itself").
    #[cfg(debug_assertions)]
    pub fn debug_open_todo_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_session_mut().todo_panel.read(cx).open {
            self.toggle_todo_board(&ToggleTodoBoard, window, cx);
        }
        // With `MYCODER_TODOS_ADD=<text>`, open the add field via the same entry point as ＋ and enter the text (issue #29 paint verification).
        if let Ok(text) = std::env::var("MYCODER_TODOS_ADD") {
            self.active_session_mut()
                .todo_panel
                .update(cx, |panel, cx| {
                    panel.start_add(window, cx);
                    if let Some(editor) = panel.add_input.clone() {
                        editor.update(cx, |editor, cx| editor.set_plain_text(&text, cx));
                    }
                });
        }
        if std::env::var("MYCODER_TODOS_PLAN").is_ok_and(|value| value == "1") {
            self.run_daily_plan_for(self.project_sessions.active, cx);
        }
        if let Ok(line) = std::env::var("MYCODER_TODOS_SEND") {
            if let Ok(line) = line.parse::<usize>() {
                // Wait for the board's background load to finish before sending the row.
                let Some(handle) = window.window_handle().downcast::<Workspace>() else {
                    return;
                };
                cx.spawn(async move |_workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1500))
                        .await;
                    let _ = handle.update(cx, |workspace, _window, cx| {
                        let text = workspace
                            .active_session_mut()
                            .todo_panel
                            .read(cx)
                            .items
                            .iter()
                            .find(|item| item.line == line)
                            .map(|item| item.text.clone());
                        match text {
                            Some(text) => {
                                eprintln!("TODOS_PROBE: ▶ sent line={line} text={text}");
                                workspace.send_todo_to_agent_for(
                                    workspace.project_sessions.active,
                                    line,
                                    text,
                                    cx,
                                );
                            }
                            None => eprintln!("TODOS_PROBE: line={line} not found"),
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Development: select all → ⌘I → feed an instruction and run it (offscreen verification for M12-8).
    /// With `accept`, poll for the proposal's arrival and apply + save (automated acceptance round trip).
    #[cfg(debug_assertions)]
    pub fn debug_inline_probe(
        &mut self,
        instruction: String,
        accept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        editor.update(cx, |view, cx| {
            let end = view.buffer().len_bytes();
            view.select_byte_range(0..end, cx);
        });
        self.open_inline_edit(&InlineEdit, window, cx);
        let Some(state) = self.active_session_mut().editor_area.inline_edit.as_mut() else {
            eprintln!("INLINE_PROBE: could not open (no editor / empty target)");
            return;
        };
        state.instruction = instruction;
        self.execute_inline_edit(window, cx);
        if !accept {
            return;
        }
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            // Every 500ms for up to 120s (`claude -p` takes several to a dozen seconds).
            for _ in 0..240 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let done = handle
                    .update(cx, |workspace, window, cx| {
                        let Some(state) = workspace
                            .active_session_mut()
                            .editor_area
                            .inline_edit
                            .as_ref()
                        else {
                            return true; // closed
                        };
                        if let Some(error) = &state.error {
                            eprintln!("INLINE_PROBE: failed {error}");
                            return true;
                        }
                        if state.proposal.is_some() {
                            workspace.accept_inline_edit(window, cx);
                            workspace.save_active(&SaveActive, window, cx);
                            eprintln!("INLINE_PROBE: applied + saved");
                            return true;
                        }
                        false
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Development: open the active file's diff tab (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_open_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_diff_tab(&OpenDiff, window, cx);
    }

    /// Development: open ⌘⇧O outline (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_outline_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_outline(&OutlineSymbols, window, cx);
    }

    /// Development: run format → save, equivalent to ⌥⇧F (offscreen verification).
    #[cfg(debug_assertions)]
    pub fn debug_format_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_format(true, window, cx);
    }

    /// Development: if the active editor is .md, switch to the formatted preview (rendered) (equivalent to ⌘⇧V).
    #[cfg(debug_assertions)]
    pub fn debug_markdown_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |editor, cx| editor.set_rendered_markdown(true, cx));
        }
    }

    /// Development: press "Restore" on the restore bar (offscreen verification; does nothing if there is no pending state).
    #[cfg(debug_assertions)]
    pub fn debug_restore_hot_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .editor_area
            .hot_exit_pending
            .is_some()
        {
            if std::env::var_os("MYCODER_HOTEXIT_DEBUG").is_some() {
                eprintln!("hotexit: running automatic restore");
            }
            self.restore_hot_exit(window, cx);
        }
    }

    /// Development: put the caret at (row, col) and show hover equivalent to ⌘K ⌘I (offscreen verification).
    /// The caret rectangle comes from the last paint, so wait a beat after moving before showing hover.
    #[cfg(debug_assertions)]
    pub fn debug_hover_probe(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        editor.update(cx, |view, cx| view.reveal_position(row, column, cx));
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                workspace.show_hover_at_caret(&ShowHover, window, cx);
            });
        })
        .detach();
    }

    /// Development: drive rail-related flows with real code and verify offscreen (M10-2).
    /// `open-branch:<name>` = open a branch on the rail as a worktree (on the rail, not in a new window).
    /// `remove-active` = remove the active slot from the rail (verify the view switches to the neighbor).
    #[cfg(debug_assertions)]
    pub fn debug_rail_probe(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(branch) = command.strip_prefix("open-branch:") {
            self.open_branch_worktree(branch.to_string(), cx);
        } else if command == "remove-active" {
            self.remove_project_slot(self.project_sessions.active, window, cx);
        }
    }

    /// Development: open the ⌘F bar with a query (offscreen verification). With `replace`, also open the replace row.
    #[cfg(debug_assertions)]
    pub fn debug_open_buffer_search(
        &mut self,
        query: String,
        replace: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_buffer_search_impl(replace.is_some(), window, cx);
        if let Some(state) = self.active_session_mut().editor_area.buffer_search.as_mut() {
            state.query = query;
            if let Some(replace) = replace {
                state.replace = replace;
            }
        }
        self.refresh_buffer_search(true, cx);
    }
}
