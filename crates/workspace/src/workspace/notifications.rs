use super::system_notifications::AgentAlert;
use crate::workspace::*;

/// One bottom-right toast (UI-SPEC §8).
pub(crate) struct Toast {
    /// Text to display (first line = what failed, following lines = reason). Tests in other modules check the contents.
    pub(crate) text: SharedString,
    color: Hsla,
    generation: u32,
    /// Destination when clicked (if absent, it is not clickable). Tests in other modules check this.
    pub(crate) action: Option<ToastAction>,
}

/// Destination when a toast is clicked.
pub(crate) enum ToastAction {
    /// Jump to the thread awaiting permission (#2).
    JumpToThread {
        session_index: usize,
        thread_index: usize,
    },
    /// Opens full text that does not fit in the toast (e.g. git hook output) in a read-only tab.
    OpenDetails { title: SharedString, text: String },
    /// Opens a page when clicked (release notes, O45 / H17). `label` is the text at the right of the toast.
    #[allow(dead_code)] // Reserved for release-note / O45 / H17 toast links; no producer yet.
    OpenUrl { url: String, label: SharedString },
}

/// Time before a toast disappears. Failures last longer because the reason takes time to read.
const TOAST_LIFETIME: std::time::Duration = std::time::Duration::from_secs(5);
const FAILURE_TOAST_LIFETIME: std::time::Duration = std::time::Duration::from_secs(12);

/// What it is waiting for (approval / question). Only the toast text and OS notification title change; handling is the same (O12).
#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitingFor {
    Permission,
    Question,
}

impl Workspace {
    pub(crate) fn on_panel_event(
        &mut self,
        panel: Entity<AgentPanel>,
        event: &agent_panel::PanelEvent,
        cx: &mut Context<Self>,
    ) {
        // Seen: same in Chat (notifications from any panel accumulate in one place).
        if let agent_panel::PanelEvent::ThreadViewed { thread_id, cleared } = event {
            self.mark_thread_notifications_read(&panel, thread_id, cx);
            if *cleared {
                cx.notify(); // redraw the rail badge and the statusbar totals
            }
            return;
        }
        // A Chat panel is not a project session (it has no TaskSpace or Captain).
        if self.chat_panel().as_ref() == Some(&panel) {
            self.on_chat_panel_event(&panel, event, cx);
            return;
        }
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.fleet_agents.contains(&panel))
        else {
            return;
        };
        // Drop Captain's recommendation for an approval that was resolved, cancelled or replaced by another request (FLEET §5.5; the next awaiting-approval or
        // end of turn also passes through here. Does nothing if there is no recommendation).
        self.prune_captain_recommendations(cx);
        // An operation needing the editor area arrived from a thread opened to the right in Chat: move to that project's Editor.
        // Things to open (pending_*) are stored on the session as usual and consumed in the same effect cycle after the move.
        if self.chat_mode()
            && self.chrome.chat_peek.as_ref() == Some(&panel)
            && self.peek_event_needs_editor(event)
        {
            self.queue_shell_effect(ShellEffect::ChatPeekHandoff(panel.clone()));
            cx.notify();
            // Treat ⤢ as "open in Editor" (Chat has no AI full-screen mode).
            if matches!(event, agent_panel::PanelEvent::ToggleFullScreenRequest) {
                return;
            }
        }
        match event {
            agent_panel::PanelEvent::ThreadViewed { .. } => {} // already handled above
            agent_panel::PanelEvent::SelectorChanged { selector, label } => {
                // Blind keyboard cycling (Shift+Tab / ⌃⇧T / ⌃X P): identical toasts replace each
                // other (rapid cycling does not stack), see `push_toast_entry`.
                self.push_selector_changed_toast(selector.as_ref(), label.as_ref(), cx);
            }
            agent_panel::PanelEvent::HumanSend { thread, text } => {
                if is_captain_thread_name(thread.as_ref()) {
                    self.refresh_captain_context(session_index, &panel, thread, cx);
                }
                self.record_human_send(session_index, thread, text, cx);
            }
            agent_panel::PanelEvent::SeatViolation { thread, tool } => {
                // A seat-rule violation (edited without asking for permission, FLEET §5.8-4). The turn is stopped.
                let text = SharedString::from(
                    i18n::t!("captain.seat_violation_news", "tool" => tool.as_ref()),
                );
                let accent = self.accent();
                // Click goes to Captain (a Captain row with no space; O13's `open_news_item`).
                self.push_news(
                    NewsKind::Captain,
                    accent,
                    thread.clone(),
                    text.clone(),
                    None,
                );
                self.push_toast(
                    SharedString::from(format!("⚑ {thread} — {text}")),
                    accent,
                    cx,
                );
            }

            agent_panel::PanelEvent::TurnStarted { .. } => {
                self.transition_task_space(
                    session_index,
                    TaskPhase::Working,
                    "agent_turn_started",
                    None,
                    cx,
                );
            }
            agent_panel::PanelEvent::OpenHistoryRequest => {
                self.project_sessions.projects[session_index]
                    .session
                    .agent_panel = panel.clone();
                // No window is available, so consume it on the next render (same detour as queued shell effects, #5).
                let target = self.slot_target(session_index).expect("slot index");
                self.queue_shell_effect(ShellEffect::OpenHistory { target });
                cx.notify();
            }
            agent_panel::PanelEvent::ToggleFullScreenRequest => {
                if self.chrome.fleet_mode {
                    // In Fleet, "full screen" = one-column stage showing only that Task (same as ⤢).
                    if (0..self.chrome.fleet_cells.len())
                        .any(|cell| self.fleet_cell_agent(cell).as_ref() == Some(&panel))
                    {
                        self.chrome.stage_columns = 1;
                        cx.notify();
                        return;
                    }
                }
                // A child event subscription has no Window. If we changed the layout directly here,
                // the focus path of the relocated AgentPanel would be orphaned and all Workspace actions would die.
                // Hand it to the common effect-cycle handling that has a Window (two consecutive requests cancel out).
                self.queue_agent_full_screen_toggle();
                cx.notify();
            }
            agent_panel::PanelEvent::TurnEnded {
                thread,
                thread_id,
                color,
                summary,
                digest,
                outcome,
                muted,
            } => {
                self.project_sessions.projects[session_index]
                    .session
                    .waiting_thread = None;
                let completed = *outcome == agent_panel::TurnOutcome::Completed;
                let is_integration_slot = self
                    .project_sessions
                    .projects
                    .get(session_index)
                    .is_some_and(|slot| slot.task_space.is_integration());
                // Captain's directives are audited as captain events (FLEET §5.6; news uses round chips).
                if is_integration_slot && is_captain_thread_name(thread.as_ref()) {
                    if completed {
                        self.record_captain_decision(
                            session_index,
                            *color,
                            digest.as_ref(),
                            summary,
                            cx,
                        );
                    }
                    self.finish_captain_turn(session_index, completed, cx);
                }
                if let Some(slot) = self.project_sessions.projects.get_mut(session_index) {
                    if !slot.task_space.is_integration() {
                        // The definitive value is the digest (end of the last message, P1); otherwise the old elapsed summary.
                        slot.task_space.result_summary =
                            Some(digest.clone().unwrap_or_else(|| summary.clone()));
                    }
                }
                let remaining = self.project_sessions.projects[session_index]
                    .session
                    .fleet_agents
                    .iter()
                    .flat_map(|panel| panel.read(cx).statuses())
                    .map(|status| status.activity)
                    .max_by_key(|activity| activity.urgency());
                let (phase, reason) = match remaining {
                    Some(agent_panel::ThreadActivity::Blocked) => {
                        (TaskPhase::Blocked, "another_agent_blocked")
                    }
                    Some(agent_panel::ThreadActivity::Working) => {
                        (TaskPhase::Working, "another_agent_working")
                    }
                    _ => (TaskPhase::ReviewReady, "all_agent_turns_ended"),
                };
                self.transition_task_space(session_index, phase, reason, digest.as_deref(), cx);
                // Captain wake (§5.3, immediate on a Task's Done transition; does not wake itself = integration).
                if !is_integration_slot {
                    self.wake_captain(session_index, cx);
                }
                if !muted {
                    self.push_toast(
                        SharedString::from(format!("● {thread} — {summary}")),
                        *color,
                        cx,
                    );
                }
                // OS notification (O12). Do not notify for Captain's own completion, since he woke himself and directed it
                // (failures, awaiting approval and awaiting a question are shown even for Captain, as they need a human).
                let captain_done = is_integration_slot
                    && is_captain_thread_name(thread.as_ref())
                    && *outcome == agent_panel::TurnOutcome::Completed;
                if !captain_done {
                    let place = self.notification_place(session_index);
                    let detail = digest.clone().unwrap_or_else(|| summary.clone());
                    self.post_agent_notification(
                        AgentAlert::from_outcome(*outcome),
                        &panel,
                        thread_id,
                        thread,
                        &place,
                        &detail,
                        *muted,
                        cx,
                    );
                }
                // Todo board: clear that thread's running marker and reload the board
                // (reflect immediately, before the watcher, when the agent checks off todos.md; M12-10).
                self.project_sessions.projects[session_index]
                    .session
                    .todo_panel
                    .update(cx, |panel, cx| panel.clear_running_color(*color, cx));
                self.reload_todo_board_for(session_index, cx);
            }
            agent_panel::PanelEvent::TurnFailed {
                thread,
                thread_id,
                color,
                message,
                muted,
            } => {
                self.project_sessions.projects[session_index]
                    .session
                    .waiting_thread = None;
                let another_running = self.project_sessions.projects[session_index]
                    .session
                    .fleet_agents
                    .iter()
                    .flat_map(|panel| panel.read(cx).statuses())
                    .any(|status| status.activity == agent_panel::ThreadActivity::Working);
                self.transition_task_space(
                    session_index,
                    if another_running {
                        TaskPhase::Working
                    } else {
                        TaskPhase::Failed
                    },
                    "agent_turn_failed",
                    Some(message),
                    cx,
                );
                // Captain wake (§5.3, immediate on Failed transitions). Captain's own failure does not advance the read position.
                let failed_slot = self.project_sessions.projects.get(session_index);
                if failed_slot.is_some_and(|slot| !slot.task_space.is_integration()) {
                    self.wake_captain(session_index, cx);
                } else if is_captain_thread_name(thread.as_ref()) {
                    self.finish_captain_turn(session_index, false, cx);
                }
                if !muted {
                    self.push_toast(
                        SharedString::from(format!("● {thread} — {message}")),
                        *color,
                        cx,
                    );
                }
                let place = self.notification_place(session_index);
                self.post_agent_notification(
                    AgentAlert::Failed,
                    &panel,
                    thread_id,
                    thread,
                    &place,
                    message,
                    *muted,
                    cx,
                );
            }
            agent_panel::PanelEvent::PermissionWaiting {
                thread,
                thread_id,
                thread_index,
                color,
                title,
                muted,
            } => self.on_thread_waiting(
                WaitingFor::Permission,
                session_index,
                &panel,
                thread,
                thread_id,
                *thread_index,
                *color,
                title,
                *muted,
                cx,
            ),
            // Elicitations (questions) go through the same net as approvals (O12; previously they only made a sound).
            agent_panel::PanelEvent::QuestionWaiting {
                thread,
                thread_id,
                thread_index,
                color,
                message,
                muted,
            } => self.on_thread_waiting(
                WaitingFor::Question,
                session_index,
                &panel,
                thread,
                thread_id,
                *thread_index,
                *color,
                message,
                *muted,
                cx,
            ),
            agent_panel::PanelEvent::ThreadAutoNamed { name } => {
                // Rename an auto-named branch (e.g. `task/task`) from this name (O23, A23; only for reserved
                // Tasks, only once).
                self.rename_auto_branch(session_index, name.clone(), cx);
                // AI naming handoff (2026-07-24): if the Task name is still a placeholder ("Task N"),
                // use the first thread's name as the Task name. Do not touch manually renamed (non-placeholder) Tasks.
                if let Some(slot) = self.project_sessions.projects.get_mut(session_index) {
                    if !slot.task_space.is_integration()
                        && is_placeholder_task_title(&slot.task_space.title)
                    {
                        slot.task_space.title = name.clone();
                        slot.name = name.clone();
                        self.persist_task_space(session_index, cx);
                        cx.notify();
                    }
                }
            }
            agent_panel::PanelEvent::SummaryReady { thread, tier2 } => {
                // Cache the Tier 2 summary (P4) in the ledger (survives restarts). Does not carry state = does not overwrite.
                let _ = thread;
                if let Some(slot) = self.project_sessions.projects.get(session_index) {
                    if !slot.task_space.is_integration() {
                        if let Some(storage) = self.persistence.storage.clone() {
                            let task_id = slot.task_space.id.as_str().to_string();
                            let payload =
                                serde_json::json!({ "tier2": tier2.as_ref() }).to_string();
                            cx.background_executor()
                                .spawn(async move {
                                    if let Err(error) =
                                        storage.append_task_event(&task_id, "tier2", &payload)
                                    {
                                        eprintln!("Failed to record tier2 summary: {error:#}");
                                    }
                                })
                                .detach();
                        }
                    }
                }
                // The Captain bar's fleet-level summary is also trigger-generated on this transition after a debounce.
                self.schedule_control_summary(cx);
                cx.notify();
            }
            agent_panel::PanelEvent::OpenDiffRequest {
                title,
                old_text,
                new_text,
            } => {
                // Review a proposal diff in a transient tab (M12-6). A window is required but cannot be obtained from the event →
                // approval cards can only be clicked in the active window, so use the most recently focused window handle.
                if let Some(diff_text) = project::unified_diff_texts(old_text, new_text, title) {
                    let mut buffer = Buffer::from_str(&diff_text);
                    buffer.set_read_only(true);
                    let target = self.slot_target(session_index).expect("slot index");
                    let title = PathBuf::from(i18n::t!("difftab.proposal_title", "title" => title));
                    self.queue_shell_effect(ShellEffect::TransientTab {
                        target,
                        title,
                        buffer: Box::new(buffer),
                    });
                    cx.notify();
                }
            }
            agent_panel::PanelEvent::OpenPathRequest { path, line, column } => {
                self.open_transcript_path(session_index, path.clone(), *line, *column, cx);
            }
            // A tool card's `▣ Preview`: open in preview mode from the start (source ⇄ via ⌘⇧V).
            agent_panel::PanelEvent::OpenPreviewRequest { path } => {
                // Clicking means "I want to see it". In AI full-screen the center is the Agent, so opening would show nothing.
                self.exit_agent_full_screen(cx);
                let target = self.slot_target(session_index).expect("slot index");
                self.queue_shell_effect(ShellEffect::Preview {
                    target,
                    path: path.clone(),
                    keeps_focus: false,
                });
                cx.notify();
            }
            agent_panel::PanelEvent::ChatRowsChanged => {}
            agent_panel::PanelEvent::SettingsSaveFailed { message } => {
                self.push_failure_toast(message.clone(), None, cx);
            }
            // URLs in a transcript go to the default browser (`open_url`).
            agent_panel::PanelEvent::OpenUrlRequest { url } => {
                self.open_url_from_session(session_index, url, cx);
            }
            agent_panel::PanelEvent::FilesTouched { files, color } => {
                for file in files {
                    self.project_sessions.projects[session_index]
                        .session
                        .agent_touched
                        .insert(file.clone(), *color);
                    // If open, color the gutter with the thread color (live attribution, M12-3).
                    if let Some(editor) = self.project_sessions.projects[session_index]
                        .session
                        .editor_area
                        .tabs
                        .iter()
                        .find(|tab| &tab.path == file)
                        .and_then(|tab| tab.editor().cloned())
                    {
                        let color = *color;
                        editor.update(cx, |view, cx| view.set_agent_mark_color(Some(color), cx));
                    }
                }
                cx.notify();
            }
        }
    }

    /// A thread stopped at a human turn (approval / question): statusbar waiting indicator, Task → Blocked,
    /// a scheduled Captain wake, a toast (click to go to that thread) and an OS notification. `detail` = what permission / the question text.
    #[allow(clippy::too_many_arguments)]
    fn on_thread_waiting(
        &mut self,
        waiting_for: WaitingFor,
        session_index: usize,
        panel: &Entity<AgentPanel>,
        thread: &SharedString,
        thread_id: &SharedString,
        thread_index: usize,
        color: Hsla,
        detail: &SharedString,
        muted: bool,
        cx: &mut Context<Self>,
    ) {
        self.project_sessions.projects[session_index]
            .session
            .waiting_thread = Some((thread.clone(), color));
        cx.notify(); // start the low-frequency awaiting-approval clock from root render (needed even when muted).
        let reason = match waiting_for {
            WaitingFor::Permission => "permission_waiting",
            WaitingFor::Question => "question_waiting",
        };
        self.transition_task_space(
            session_index,
            TaskPhase::Blocked,
            reason,
            (!detail.is_empty()).then(|| detail.as_ref()),
            cx,
        );
        // Captain wake (§5.3; Blocked has a 15s threshold = do not wake if a human answers promptly).
        let blocked_slot = self.project_sessions.projects.get(session_index);
        if blocked_slot.is_some_and(|slot| !slot.task_space.is_integration()) {
            self.wake_captain_for_blocked(session_index, cx);
        }
        if !muted {
            let waiting = match waiting_for {
                WaitingFor::Permission => i18n::t!("agent.waiting_permission"),
                WaitingFor::Question => i18n::t!("agent.waiting_question"),
            };
            self.push_toast_linked(
                SharedString::from(format!("● {thread} — {waiting}")),
                color,
                (self.project_sessions.projects[session_index]
                    .session
                    .fleet_agents
                    .len()
                    == 1)
                    .then_some((session_index, thread_index)),
                cx,
            );
        }
        let alert = match waiting_for {
            WaitingFor::Permission => AgentAlert::Permission,
            WaitingFor::Question => AgentAlert::Question,
        };
        let place = self.notification_place(session_index);
        self.post_agent_notification(alert, panel, thread_id, thread, &place, detail, muted, cx);
    }

    /// The "where" shown in an OS notification body: the Task title if there is one, otherwise the project name.
    fn notification_place(&self, session_index: usize) -> SharedString {
        self.project_sessions
            .projects
            .get(session_index)
            .map(|slot| {
                if slot.task_space.is_integration() {
                    slot.name.clone()
                } else {
                    slot.task_space.title.clone()
                }
            })
            .unwrap_or_default()
    }

    /// Adds a news item (Control P2; newest first, limit 100).
    /// **Call only from the same place that writes task_events** (news = mirror of the ledger; Captain's directives use the same path).
    pub(crate) fn push_news(
        &mut self,
        kind: NewsKind,
        color: Hsla,
        title: SharedString,
        text: SharedString,
        space: Option<SpaceId>,
    ) {
        let at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        self.notifications.news.insert(
            0,
            NewsItem {
                at_ms,
                color,
                title,
                text,
                kind,
                space,
            },
        );
        self.notifications.news.truncate(100);
    }

    /// Maps one phase transition to a news row's text (mock format: "Awaiting approval — content", "→ merge_ready — radar ✓").
    pub(crate) fn news_text_for_phase(
        phase: TaskPhase,
        digest: Option<&str>,
    ) -> (NewsKind, SharedString) {
        let text = match phase {
            TaskPhase::Blocked => i18n::t!("news.waiting", "title" => digest.unwrap_or("…")),
            TaskPhase::Failed => i18n::t!("news.failed", "detail" => digest.unwrap_or("")),
            _ => match digest {
                Some(digest) => format!("→ {} — {digest}", phase.as_str()),
                None => format!("→ {}", phase.as_str()),
            },
        };
        let kind = match phase {
            TaskPhase::Blocked => NewsKind::Permission,
            TaskPhase::Integrating | TaskPhase::Integrated => NewsKind::Integration,
            TaskPhase::ReviewReady => NewsKind::Digest,
            _ => NewsKind::PhaseChange,
        };
        (kind, SharedString::from(text))
    }

    /// Events from a thread to the right in Chat that need an Editor screen. Those that only go to the default app / browser
    /// (folders, formats mycoder cannot render, non-localhost URLs) can stay in Chat.
    fn peek_event_needs_editor(&self, event: &agent_panel::PanelEvent) -> bool {
        match event {
            agent_panel::PanelEvent::OpenPathRequest { path, .. } => {
                !(path.is_dir() || opens_in_default_app(path))
            }
            agent_panel::PanelEvent::OpenPreviewRequest { .. }
            | agent_panel::PanelEvent::OpenDiffRequest { .. }
            | agent_panel::PanelEvent::OpenHistoryRequest
            | agent_panel::PanelEvent::ToggleFullScreenRequest => true,
            _ => false,
        }
    }

    /// Adds a toast (bottom-right, auto-dismiss after 5 seconds; UI-SPEC §8).
    /// Opens a path link from a transcript (M12-17).
    ///
    /// Things mycoder can show internally (text / images / PDF / HTML previews) open in tabs;
    /// only folders and formats mycoder cannot render go to the OS default. The original ROADMAP said "`.html` opens in a
    /// browser", but M14 added an HTML preview tab and **explorer clicks now open internally**,
    /// so we unified on opening internally to avoid the same file opening differently by path (2026-09-16).
    pub(crate) fn open_transcript_path(
        &mut self,
        session_index: usize,
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if path.is_dir() || opens_in_default_app(&path) {
            if let Err(error) = project::open_with_default_app_local(&path) {
                eprintln!("Could not open in the default app: {error:#}");
                let color = self
                    .project_sessions
                    .projects
                    .get(session_index)
                    .map(|slot| slot.color)
                    .unwrap_or_else(|| project_color(0));
                self.push_toast(
                    i18n::t!("link.open_failed", "target" => path.display().to_string()).into(),
                    color,
                    cx,
                );
            }
            return;
        }
        // From here on we put tabs in the editor area. In AI full-screen the center is replaced by the Agent,
        // so opening would show nothing (reported 2026-11-12). A click means "I want to see it", so collapse that mode.
        self.exit_agent_full_screen(cx);
        // When `.html` is referenced **without a line number**, show the formatted preview rather than the source
        // (it is pasted with the intent to show it; with a line number the user wants that line's source, so fall through).
        let target = self.slot_target(session_index).expect("slot index");
        if line.is_none() && lang::language_for_path(&path) == Some(lang::LanguageId::Html) {
            self.queue_shell_effect(ShellEffect::Preview {
                target,
                path,
                keeps_focus: false,
            });
            cx.notify();
            return;
        }
        // Lines/columns arrive 1-based (`:0` is treated as the start).
        self.queue_shell_effect(ShellEffect::Navigation {
            target,
            path,
            line: line.unwrap_or(1).saturating_sub(1) as usize,
            column: column.unwrap_or(1).saturating_sub(1) as usize,
        });
        cx.notify();
    }

    pub(crate) fn push_toast(&mut self, text: SharedString, color: Hsla, cx: &mut Context<Self>) {
        self.push_toast_linked(text, color, None, cx);
    }

    /// A toast with a jump target. If `link = Some((session_index, thread_index))`, clicking
    /// switches to that project + thread (clicking a permission-wait notification jumps to its tab; #2).
    pub(crate) fn push_toast_linked(
        &mut self,
        text: SharedString,
        color: Hsla,
        link: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        let action = link.map(|(session_index, thread_index)| ToastAction::JumpToThread {
            session_index,
            thread_index,
        });
        self.push_toast_entry(text, color, action, TOAST_LIFETIME, cx);
    }

    /// Failure notification. `text` is the gist (headline + start of the reason); if `details` does not fit the gist,
    /// clicking opens the full text in a tab titled `title` (e.g. hook output; shown longer because it takes time to read).
    pub(crate) fn push_failure_toast(
        &mut self,
        text: SharedString,
        details: Option<(SharedString, String)>,
        cx: &mut Context<Self>,
    ) {
        let color = self.accent();
        let action = details.map(|(title, text)| ToastAction::OpenDetails { title, text });
        self.push_toast_entry(text, color, action, FAILURE_TOAST_LIFETIME, cx);
    }

    /// One-line HUD for a blind keyboard cycle (Shift+Tab / ⌃⇧T / ⌃X P): the new agent/variant/mode
    /// as a toast, so the result is visible without looking at the pill. Rapid cycling replaces the
    /// previous line instead of stacking (identical texts only; other toasts are untouched).
    pub(crate) fn push_selector_changed_toast(
        &mut self,
        selector: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let text = match selector {
            "agent" => i18n::t!("agent.toast_selector_agent", "agent" => label),
            "variant" => i18n::t!("agent.toast_selector_variant", "variant" => label),
            "mode" => i18n::t!("agent.toast_selector_mode", "mode" => label),
            other => format!("{other} → {label}"),
        };
        let text = SharedString::from(text);
        self.notifications.toasts.retain(|toast| toast.text != text);
        self.push_toast(text, self.accent(), cx);
    }

    /// A toast that opens a page when clicked (shown longer because it takes time to read).
    fn push_toast_entry(
        &mut self,
        text: SharedString,
        color: Hsla,
        action: Option<ToastAction>,
        lifetime: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        self.notifications.toast_gen = self.notifications.toast_gen.wrapping_add(1);
        let generation = self.notifications.toast_gen;
        self.notifications.toasts.push(Toast {
            text,
            color,
            generation,
            action,
        });
        if self.notifications.toasts.len() > 4 {
            self.notifications.toasts.remove(0);
        }
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            cx.background_executor().timer(lifetime).await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace
                    .notifications
                    .toasts
                    .retain(|toast| toast.generation != generation);
                cx.notify();
            });
        })
        .detach();
    }

    /// For tests: the toasts currently shown (body, whether full text is attached). Used only by tests that run git hooks
    /// (`#[cfg(unix)]`), so it is behind the same condition (avoids unused warnings with `-D warnings` on Windows).
    #[cfg(all(test, unix))]
    pub(crate) fn toast_snapshot(&self) -> Vec<(String, bool)> {
        self.notifications
            .toasts
            .iter()
            .map(|toast| {
                (
                    toast.text.to_string(),
                    matches!(toast.action, Some(ToastAction::OpenDetails { .. })),
                )
            })
            .collect()
    }

    /// Dev-only: same entry point as clicking "Full text ›" on the last toast (`MYCODER_GIT_PROBE`'s `details`).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_open_last_toast_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let details =
            self.notifications
                .toasts
                .iter()
                .rev()
                .find_map(|toast| match &toast.action {
                    Some(ToastAction::OpenDetails { title, text }) => {
                        Some((title.clone(), text.clone()))
                    }
                    _ => None,
                });
        match details {
            Some((title, text)) => self.open_toast_details(title, text, window, cx),
            None => eprintln!("GIT_PROBE: no toast with full text"),
        }
    }

    /// Opens a toast's "Full text" in a read-only tab (read in the Editor = leave Fleet for the Editor if needed).
    fn open_toast_details(
        &mut self,
        title: SharedString,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chrome.fleet_mode = false;
        let mut buffer = Buffer::from_str(&text);
        buffer.set_read_only(true);
        self.open_transient_tab(PathBuf::from(title.as_ref()), buffer, window, cx);
    }

    /// Jumps to a thread awaiting permission from a notification/toast. Behaves like clicking the herd row in Fleet or normal mode.
    pub(crate) fn jump_to_thread(
        &mut self,
        session_index: usize,
        thread_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_index >= self.project_sessions.projects.len() {
            return;
        }
        if self.chat_mode() {
            // Open on the right while staying in Chat (so approvals/questions can be answered in place).
            let panel = self.project_sessions.projects[session_index]
                .session
                .agent_panel
                .clone();
            self.open_chat_peek(panel, thread_index, window, cx);
        } else if self.chrome.fleet_mode {
            // Fleet mode does not show the Agent dock. Put that agent on the grid and expand it.
            self.reveal_agent_in_fleet(session_index, thread_index, window, cx);
        } else {
            self.switch_project(session_index, window, cx);
            let panel = self.project_sessions.projects[session_index]
                .session
                .agent_panel
                .clone();
            panel.update(cx, |panel, cx| panel.focus_thread(thread_index, cx));
            self.select_surface(SurfaceSelection::Agent);
            cx.notify();
        }
    }

    /// Toast rendering (bottom-right stack, M12-5).
    pub(crate) fn render_toasts(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.notifications.toasts.is_empty() {
            return None;
        }
        let theme = self.theme.clone();
        Some(
            div()
                .absolute()
                .bottom(px(38.))
                .right(px(16.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(self.notifications.toasts.iter().map(|entry| {
                    // Long body text (e.g. the failure reason) wraps instead of overflowing to the left.
                    let mut toast = div()
                        .id(("toast", entry.generation as usize))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .max_w(px(520.))
                        .px(px(12.))
                        .py(px(8.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(entry.color.alpha(0.5))
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .text_size(px(12.))
                        .text_color(theme.fg0)
                        .child(div().min_w_0().child(entry.text.clone()));
                    match &entry.action {
                        // Toasts with a jump target (permission wait) are clickable to reach the relevant tab (#2).
                        Some(ToastAction::JumpToThread {
                            session_index,
                            thread_index,
                        }) => {
                            let (session_index, thread_index) = (*session_index, *thread_index);
                            toast = toast.cursor_pointer().on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.jump_to_thread(session_index, thread_index, window, cx);
                                }),
                            );
                        }
                        // Toasts with full text (e.g. git hook output) open in a read-only tab when clicked.
                        Some(ToastAction::OpenDetails { title, text }) => {
                            let (title, text) = (title.clone(), text.clone());
                            toast = toast
                                .cursor_pointer()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(i18n::t!("toast.open_details"))),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |this, _event: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.open_toast_details(
                                                title.clone(),
                                                text.clone(),
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                );
                        }
                        // Toasts with a page (release notes) open in the default browser when clicked.
                        Some(ToastAction::OpenUrl { url, label }) => {
                            let url = url.clone();
                            toast = toast
                                .cursor_pointer()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(label.clone()),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |_this, _event: &MouseDownEvent, _window, cx| {
                                            cx.stop_propagation();
                                            cx.open_url(&url);
                                        },
                                    ),
                                );
                        }
                        None => {}
                    }
                    toast
                }))
                .into_any_element(),
        )
    }

    // ── hot exit (crash resilience, M10; storage = redb storage crate) ──

    // Writes snapshots of dirty buffers to the DB (2-second debounce). Removes those that became clean.
    // Called on every edit notification, but only the last generation actually runs. Writes happen in the background.
}

/// Formats mycoder cannot render internally (= clicking falls back to the OS default).
/// Text, images, PDF and HTML open in internal tabs, so they are not included here.
fn opens_in_default_app(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "zip"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "7z"
            | "rar"
            | "dmg"
            | "pkg"
            | "app"
            | "mp4"
            | "mov"
            | "m4v"
            | "avi"
            | "mkv"
            | "mp3"
            | "wav"
            | "aiff"
            | "m4a"
            | "flac"
            | "xlsx"
            | "xls"
            | "docx"
            | "doc"
            | "pptx"
            | "ppt"
            | "sketch"
            | "psd"
            | "ai"
            | "key"
            | "numbers"
            | "pages"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.html` opens in **mycoder's formatted preview**, neither a browser nor the source view
    /// (2026-09-16, user decision). When referenced with a line number, however, the user wants that line's source.
    #[test]
    fn html_links_choose_preview_only_without_a_line_number() {
        let html = Path::new("docs/index.html");
        assert_eq!(
            lang::language_for_path(html),
            Some(lang::LanguageId::Html),
            "HTML detection is unified in lang"
        );
        assert!(
            !opens_in_default_app(html),
            "Does not fall back to the OS default"
        );
    }

    #[test]
    fn default_app_is_only_for_what_mycoder_cannot_draw() {
        // Things mycoder can show internally = open in tabs (HTML uses the M14 preview; images/PDF use dedicated tabs).
        for inside in [
            "docs/index.html",
            "crates/ui/src/links.rs",
            "assets/logo.png",
            "docs/spec.pdf",
            "README",
            ".gitignore",
        ] {
            assert!(
                !opens_in_default_app(Path::new(inside)),
                "Should open inside mycoder: {inside}"
            );
        }
        // Only things it cannot render internally go to the OS default.
        for outside in ["dist/mycoder.dmg", "note.xlsx", "clip.MP4", "song.wav"] {
            assert!(
                opens_in_default_app(Path::new(outside)),
                "Should fall back to the OS default: {outside}"
            );
        }
    }
}
