//! Needs attention — the permanent Fleet sidebar queue (FLEET §3.2-1, formerly item ③ of the P3 control tab).
//!
//! The control tab (header / Captain bar / activity cards / integration pipeline) was removed in F3 (2026-09-16).
//! What remains here is **queue derivation** (`control_attention_queue`, re-derived from the ledger and memory on every render),
//! **card rendering** (`render_attention_card`, with **inline actions** for allow/deny, Radar, Integrate, and confirm —
//! pending approvals only get a one-line Captain recommendation ✳, see `captain_recommendations.rs`),
//! immersion into the first item via ⏎ / ⌘⇧U, and the Captain bar's ✳ summary (Tier 2, 5s debounce).
//! The full-screen control view remains separately as the reference for remote control (P9, `mock/fleet-dashboard.html`).
//!
//! **Rules** (FLEET-ARCHITECTURE invariants): color only identifies a thread/task, state is shown by shape and motion,
//! terracotta ✳ marks LLM-generated text (not shown before Tier 2), and no Git/DB/Host I/O during render (read memory only).

use crate::workspace::*;

/// Destination of ⌘⇧U.
#[derive(Clone)]
enum AttentionTarget {
    Thread {
        session_index: usize,
        panel: Entity<AgentPanel>,
        thread_index: usize,
    },
    Chat {
        panel: Entity<AgentPanel>,
        thread_id: SharedString,
    },
}

/// One item in the needs-attention queue. Priority: Blocked (longest elapsed first) → Failed → review types → unseen Done.
pub(super) struct AttentionItem {
    session_index: usize,
    panel: Entity<AgentPanel>,
    thread_index: usize,
    color: Hsla,
    title: SharedString,
    branch: Option<SharedString>,
    pub(super) kind: AttentionKind,
}

pub(super) enum AttentionKind {
    /// Pending approval (inline allow/deny; choice labels come verbatim from what ACP advertised for the agent).
    Permission(agent_panel::PermissionCard),
    /// Pending question (O12). Choices are made on the thread card (they may span multiple fields), so
    /// this only shows the question text and lets the user immerse into it.
    Question(agent_panel::QuestionCard),
    /// A failed task (immerse to give correction instructions or discard).
    Failed {
        digest: Option<SharedString>,
        tier2: Option<SharedString>,
    },
    /// review_ready / changes_requested / merge_ready (human gate for Radar and Integrate).
    Review {
        phase: TaskPhase,
        digest: Option<SharedString>,
        tier2: Option<SharedString>,
        /// Reason integration was refused because of local changes in the integration space (names files, only while merge_ready, 2026-10-03).
        blocked: Option<SharedString>,
    },
    /// Unseen Done latch for a thread (Confirm performs the confirmed Done→Idle transition, herdr's done/idle distinction).
    DoneUnread {
        digest: Option<SharedString>,
        tier2: Option<SharedString>,
    },
    /// A Captain proposal (only approved rows get a worktree and branch, FLEET §5.5).
    Proposal { proposal_id: String, rows: usize },
}

/// Number of items passed to the ✳ summary (counted in the same pass as queue collection).
struct ControlStats {
    attention: usize,
    done_unread: usize,
    working: usize,
}

/// ✳ row (Tier 2, P4). **Terracotta ✳ marks LLM-generated text** (rule) plus italics.
fn tier2_line(tier2: &Option<SharedString>, theme: &Theme) -> Option<gpui::AnyElement> {
    tier2.as_ref().map(|text| {
        div()
            .flex()
            .items_baseline()
            .gap(px(5.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(theme_core::claude_bullet())
                    .child("✳"),
            )
            .child(
                div()
                    .flex_1() // min_w_0 goes with flex_1 (alone it collapses to zero width and disappears)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.))
                    .italic()
                    .text_color(theme.fg1)
                    .child(text.clone()),
            )
            .into_any_element()
    })
}

/// Short display of elapsed seconds (45s / 12m / 1h05).
fn elapsed_label(secs: u64) -> SharedString {
    if secs < 60 {
        SharedString::from(format!("{secs}s"))
    } else if secs < 3600 {
        SharedString::from(format!("{}m", secs / 60))
    } else {
        SharedString::from(format!("{}h{:02}", secs / 3600, (secs % 3600) / 60))
    }
}

impl Workspace {
    /// ⌘⇧U / status bar tally: go to the next item awaiting confirmation (works in any mode, UI-SPEC §8).
    /// Fleet's ⏎ prefers the first card marked "Next ⏎" (the selected repository).
    pub(crate) fn control_next(
        &mut self,
        _: &ControlNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.fleet_mode {
            let active_repository = self.active_repository_key();
            let head = self.control_attention_queue(cx).into_iter().find(|item| {
                Some(self.project_sessions.projects[item.session_index].repository_key())
                    == active_repository
            });
            if let Some(head) = head {
                self.project_sessions.projects[head.session_index]
                    .session
                    .agent_panel = head.panel;
                self.immerse_from_control(head.session_index, head.thread_index, window, cx);
                return;
            }
        }
        let targets = self.attention_targets(cx);
        let Some(target) = targets
            .iter()
            .find(|target| !self.is_current_attention_target(target, cx))
            .or_else(|| targets.first())
            .cloned()
        else {
            return;
        };
        match target {
            AttentionTarget::Thread {
                session_index,
                panel,
                thread_index,
            } => {
                if self.chat_mode() {
                    self.set_chat_mode(false, window, cx);
                }
                self.project_sessions.projects[session_index]
                    .session
                    .agent_panel = panel;
                self.jump_to_thread(session_index, thread_index, window, cx);
            }
            AttentionTarget::Chat { panel, thread_id } => {
                self.jump_to_notified_thread(&panel.downgrade(), &thread_id, window, cx);
            }
        }
    }

    /// Order when cycling Next: waiting on you (all repositories and Chat) → unseen (all repositories and Chat).
    fn attention_targets(&self, cx: &App) -> Vec<AttentionTarget> {
        let mut waiting = Vec::new();
        let mut unread = Vec::new();
        for item in self.control_attention_queue(cx) {
            let target = AttentionTarget::Thread {
                session_index: item.session_index,
                panel: item.panel,
                thread_index: item.thread_index,
            };
            match item.kind {
                AttentionKind::Permission(_)
                | AttentionKind::Question(_)
                | AttentionKind::Failed { .. }
                | AttentionKind::Proposal { .. } => waiting.push(target),
                AttentionKind::DoneUnread { .. } => unread.push(target),
                // Items awaiting review belong to Fleet's decision column and are not counted as Editor confirmations.
                AttentionKind::Review { .. } => {}
            }
        }
        if let Some(panel) = self.chat_panel() {
            for status in panel.read(cx).statuses() {
                let target = AttentionTarget::Chat {
                    panel: panel.clone(),
                    thread_id: status.thread_id.clone(),
                };
                match status.activity {
                    agent_panel::ThreadActivity::Blocked => waiting.push(target),
                    agent_panel::ThreadActivity::Done { .. } => unread.push(target),
                    _ => {}
                }
            }
        }
        waiting.extend(unread);
        waiting
    }

    fn is_current_attention_target(&self, target: &AttentionTarget, cx: &App) -> bool {
        match target {
            AttentionTarget::Thread {
                session_index,
                panel,
                thread_index,
            } => {
                !self.chat_mode()
                    && self.project_sessions.active == *session_index
                    && self.project_sessions.projects[*session_index]
                        .session
                        .agent_panel
                        == *panel
                    && panel.read(cx).active_thread() == *thread_index
            }
            AttentionTarget::Chat { panel, thread_id } => {
                self.chat_mode()
                    && panel
                        .read(cx)
                        .thread_position(thread_id)
                        .is_some_and(|index| index == panel.read(cx).active_thread())
            }
        }
    }

    /// Fleet-level ✳ summary (Tier 2, P4): debounce transitions affecting the queue for 1 s, then
    /// generate with a one-shot template.
    /// If another transition arrives during generation, discard it via the generation counter (only the latest runs). On failure, keep the previous text
    /// (a **summary never overwrites state** — numbers and the queue always come from the fact layer).
    pub(crate) fn schedule_control_summary(&mut self, cx: &mut Context<Self>) {
        if !settings::get(cx).tier2_summaries || !self.chrome.fleet_mode {
            return;
        }
        let Some(template) = agent_panel::default_oneshot_template(cx) else {
            return; // default agent without oneshot support → keep the factual text (natural fallback)
        };
        let Some(slot) = self
            .project_sessions
            .projects
            .iter()
            .find(|slot| slot.task_space.is_integration())
            .or_else(|| self.project_sessions.projects.first())
        else {
            return;
        };
        let host = slot.worktree.host().clone();
        let cwd = slot.worktree.root().to_path_buf();
        self.control_summary_gen = self.control_summary_gen.wrapping_add(1);
        let generation = self.control_summary_gen;
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            // Debounce: if another transition arrived during that second, this generation is dropped
            // and the newer one runs instead.
            let facts = workspace.update(cx, |workspace, cx| {
                (workspace.control_summary_gen == generation)
                    .then(|| workspace.control_summary_facts(cx))
            });
            let Ok(Some(input)) = facts else {
                return;
            };
            let generated = cx
                .background_executor()
                .spawn(async move {
                    // No quotes, $, or backticks (sh -c embedding; the oneshot_line_on contract).
                    let prompt = i18n::t!("control.summary_prompt");
                    project::oneshot_line_on(host.as_ref(), &cwd, &input, &template, &prompt, 80)
                })
                .await;
            let Ok(line) = generated else {
                return; // failure → keep the factual text (the UI stays complete)
            };
            let _ = workspace.update(cx, |workspace, cx| {
                if workspace.control_summary_gen == generation {
                    workspace.control_summary = Some(SharedString::from(line));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Current state passed to the summary oneshot (a compression of the fact layer, the middle tier of the three-level digest; the full transcript is not passed).
    fn control_summary_facts(&self, cx: &App) -> String {
        let queue = self.control_attention_queue(cx);
        let stats = self.control_stats(&queue, cx);
        let mut lines = vec![i18n::t!(
            "control.facts_stats",
            "working" => stats.working,
            "attention" => stats.attention,
            "done" => stats.done_unread,
        )];
        for item in queue.iter().take(4) {
            let detail = match &item.kind {
                AttentionKind::Permission(card) => i18n::t!(
                    "control.facts_permission",
                    "elapsed" => elapsed_label(card.waited_secs),
                    "title" => &card.title,
                ),
                AttentionKind::Question(card) => i18n::t!(
                    "control.facts_question",
                    "elapsed" => elapsed_label(card.waited_secs),
                    "message" => &card.message,
                ),
                AttentionKind::Failed { digest, .. } => {
                    i18n::t!("control.facts_failed", "digest" => digest.clone().unwrap_or_default())
                }
                AttentionKind::Review {
                    phase,
                    digest,
                    blocked,
                    ..
                } => {
                    let detail = blocked.clone().or_else(|| digest.clone());
                    format!("{}: {}", phase.as_str(), detail.unwrap_or_default())
                }
                AttentionKind::DoneUnread { digest, .. } => {
                    i18n::t!("control.facts_done_unread", "digest" => digest.clone().unwrap_or_default())
                }
                AttentionKind::Proposal { rows, .. } => {
                    i18n::t!("captain.facts_proposal", "n" => rows)
                }
            };
            let branch = item
                .branch
                .as_ref()
                .map(|branch| format!(" ({branch})"))
                .unwrap_or_default();
            lines.push(format!("- {}{branch}: {detail}", item.title));
        }
        lines.join("\n")
    }

    /// Immersion from the control view = switch to the cell surface (Graph) and enlarge the cell of the relevant thread (reuse the existing reveal).
    fn immerse_from_control(
        &mut self,
        session_index: usize,
        thread_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_agent_in_fleet(session_index, thread_index, window, cx);
    }

    /// Build the needs-attention queue (re-derived from memory on every render; no state is kept — the ledger is the memory, by principle).
    pub(super) fn control_attention_queue(&self, cx: &App) -> Vec<AttentionItem> {
        let mut blocked: Vec<(u64, AttentionItem)> = Vec::new();
        let mut failed = Vec::new();
        let mut review = Vec::new();
        let mut done = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            let Some(session) = self.project_sessions.session(index) else {
                continue;
            };
            let statuses = session.agent_statuses(cx);
            let is_task = !slot.task_space.is_integration();
            let card_title: SharedString = if is_task {
                slot.task_space.title.clone()
            } else {
                slot.name.clone()
            };
            let branch = slot
                .branch
                .clone()
                .or_else(|| slot.worktree_branch.clone())
                .map(SharedString::from);
            // For a task that already has a phase-derived card, do not also show a Done latch for the same event.
            let slot_covered = is_task
                && matches!(
                    slot.task_space.phase,
                    TaskPhase::Failed
                        | TaskPhase::ReviewReady
                        | TaskPhase::ChangesRequested
                        | TaskPhase::MergeReady
                );
            for (panel, thread_index, status) in &statuses {
                let thread_index = *thread_index;
                match status.activity {
                    agent_panel::ThreadActivity::Blocked => {
                        // Pending approval comes first (if both arrive, the thread card also shows approval first), otherwise pending question.
                        let waiting = match panel.read(cx).permission_card(thread_index) {
                            Some(card) => Some((card.waited_secs, AttentionKind::Permission(card))),
                            None => panel
                                .read(cx)
                                .question_card(thread_index)
                                .map(|card| (card.waited_secs, AttentionKind::Question(card))),
                        };
                        if let Some((waited_secs, kind)) = waiting {
                            blocked.push((
                                waited_secs,
                                AttentionItem {
                                    session_index: index,
                                    panel: panel.clone(),
                                    thread_index,
                                    color: status.color,
                                    title: card_title.clone(),
                                    branch: branch.clone(),
                                    kind,
                                },
                            ));
                        }
                    }
                    agent_panel::ThreadActivity::Done { .. } if !slot_covered => {
                        done.push(AttentionItem {
                            session_index: index,
                            panel: panel.clone(),
                            thread_index,
                            color: status.color,
                            title: card_title.clone(),
                            branch: branch.clone(),
                            kind: AttentionKind::DoneUnread {
                                digest: status.digest.clone(),
                                tier2: status.tier2.clone(),
                            },
                        });
                    }
                    _ => {}
                }
            }
            if is_task {
                let representative = statuses
                    .iter()
                    .max_by_key(|(_, _, status)| status.activity.urgency())
                    .map(|(panel, thread_index, status)| {
                        (
                            *thread_index,
                            status.color,
                            status.digest.clone(),
                            status.tier2.clone(),
                            panel.clone(),
                        )
                    })
                    .unwrap_or((0, slot.color, None, None, session.agent_panel.clone()));
                let digest = slot.task_space.result_summary.clone().or(representative.2);
                let tier2 = representative.3;
                match slot.task_space.phase {
                    TaskPhase::Failed => failed.push(AttentionItem {
                        session_index: index,
                        panel: representative.4.clone(),
                        thread_index: representative.0,
                        color: representative.1,
                        title: card_title.clone(),
                        branch: branch.clone(),
                        kind: AttentionKind::Failed { digest, tier2 },
                    }),
                    TaskPhase::ReviewReady
                    | TaskPhase::ChangesRequested
                    | TaskPhase::MergeReady => review.push(AttentionItem {
                        session_index: index,
                        panel: representative.4.clone(),
                        thread_index: representative.0,
                        color: representative.1,
                        title: card_title.clone(),
                        branch: branch.clone(),
                        kind: AttentionKind::Review {
                            phase: slot.task_space.phase,
                            digest,
                            tier2,
                            // For a task whose integration was refused due to local changes in the integration space, append the reason (naming the files) —
                            // only while merge_ready and until Integrate is pressed again, 2026-10-03.
                            blocked: (slot.task_space.phase == TaskPhase::MergeReady)
                                .then(|| {
                                    self.chrome
                                        .task_integration_blocked
                                        .get(&slot.task_space.id)
                                })
                                .flatten()
                                .cloned(),
                        },
                    }),
                    _ => {}
                }
            }
        }
        // Blocked items are ordered by longest wait (mock: by elapsed time).
        blocked.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut queue: Vec<AttentionItem> = blocked.into_iter().map(|(_, item)| item).collect();
        queue.extend(self.proposal_attention_items(cx));
        queue.extend(failed);
        queue.extend(review);
        queue.extend(done);
        queue
    }

    /// Number of items waiting on you (the Dock badge sums across all windows, UI-SPEC §8). Counting lives only in `attention_totals`.
    pub(crate) fn attention_badge_count(&self, cx: &App) -> usize {
        self.attention_totals(cx).waiting
    }

    /// If a task is stopped by a **question only**, use that question thread (if even one approval is pending, return `None`
    /// so the task card's Next stays Allow). Used to turn Next into Answer (O12).
    pub(super) fn question_only_thread(
        &self,
        session_index: usize,
        cx: &App,
    ) -> Option<(Entity<AgentPanel>, usize)> {
        let session = self.project_sessions.session(session_index)?;
        let mut question = None;
        for panel in &session.fleet_agents {
            let reader = panel.read(cx);
            for (thread, (_, _, activity)) in reader.beacons().into_iter().enumerate() {
                if activity != agent_panel::ThreadActivity::Blocked {
                    continue;
                }
                if reader.permission_card(thread).is_some() {
                    return None;
                }
                if question.is_none() && reader.question_card(thread).is_some() {
                    question = Some((panel.clone(), thread));
                }
            }
        }
        question
    }

    /// Proposal cards (for the open integration-space repository). To allow immersion into Captain's conversation,
    /// bind each card to the integration-space panel and the Captain-seat thread.
    fn proposal_attention_items(&self, cx: &App) -> Vec<AttentionItem> {
        let mut items = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            // Even with several slots treated as integration spaces, show only one card on the main integration space (Captain's home).
            if self.integration_slot_for(slot.repository_key()) != Some(index) {
                continue;
            }
            let Some(panel) = self
                .project_sessions
                .session(index)
                .and_then(|session| session.fleet_agents.first())
                .cloned()
            else {
                continue;
            };
            let thread_index = panel
                .read(cx)
                .seat_thread(captain::CAPTAIN_SEAT)
                .unwrap_or_else(|| panel.read(cx).active_thread());
            for proposal in self.captain_proposals_for(slot.repository_key()) {
                items.push(AttentionItem {
                    session_index: index,
                    panel: panel.clone(),
                    thread_index,
                    color: slot.color,
                    title: SharedString::from(i18n::t!(
                        "captain.proposal_title",
                        "n" => proposal.tasks.len()
                    )),
                    branch: None,
                    kind: AttentionKind::Proposal {
                        proposal_id: proposal.record.id.clone(),
                        rows: proposal.tasks.len(),
                    },
                });
            }
        }
        items
    }

    /// Header numbers (counted in one pass from the same source as the queue, reading only memory during render).
    fn control_stats(&self, queue: &[AttentionItem], cx: &App) -> ControlStats {
        let mut stats = ControlStats {
            attention: 0,
            done_unread: 0,
            working: 0,
        };
        for item in queue {
            match &item.kind {
                AttentionKind::Permission(_)
                | AttentionKind::Question(_)
                | AttentionKind::Failed { .. }
                | AttentionKind::Proposal { .. } => stats.attention += 1,
                AttentionKind::Review { .. } | AttentionKind::DoneUnread { .. } => {
                    stats.done_unread += 1
                }
            }
        }
        for session in self.project_sessions.sessions() {
            for (_, _, status) in session.agent_statuses(cx) {
                if status.activity == agent_panel::ThreadActivity::Working {
                    stats.working += 1;
                }
            }
        }
        stats
    }

    /// ③ Needs-attention queue (336px on the left). Buttons in a card complete the decision **in place** (no immersion needed, as a rule).
    pub(super) fn render_stage_attention(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let queue: Vec<_> = self
            .control_attention_queue(cx)
            .into_iter()
            .filter(|item| {
                Some(self.project_sessions.projects[item.session_index].repository_key())
                    == self.active_repository_key()
            })
            .collect();
        let mut list =
            div()
                .id("stage-attention")
                .flex_none()
                .max_h(px(300.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(8.))
                .child(div().text_size(px(10.)).text_color(self.theme.fg2).child(
                    SharedString::from(format!("{} {}", i18n::t!("control.queue"), queue.len())),
                ));
        for (position, item) in queue.iter().enumerate() {
            list = list.child(self.render_attention_card(position, item, cx));
        }
        list.into_any_element()
    }

    /// One queue card. The button row depends on the kind (allow-type cards use the exact labels advertised by the agent).
    fn render_attention_card(
        &self,
        position: usize,
        item: &AttentionItem,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let session_index = item.session_index;
        let thread_index = item.thread_index;
        let focus_panel = item.panel.clone();
        let urgent = matches!(
            item.kind,
            AttentionKind::Permission(_)
                | AttentionKind::Question(_)
                | AttentionKind::Proposal { .. }
        );
        let activity = match &item.kind {
            AttentionKind::Permission(_)
            | AttentionKind::Question(_)
            | AttentionKind::Proposal { .. } => agent_panel::ThreadActivity::Blocked,
            AttentionKind::Failed { .. } => agent_panel::ThreadActivity::Done { interrupted: true },
            AttentionKind::Review { .. } | AttentionKind::DoneUnread { .. } => {
                agent_panel::ThreadActivity::Done { interrupted: false }
            }
        };
        // Shared button appearance. primary is the first action (Allow / Integrate / Confirm).
        let button = |id: (&'static str, usize),
                      label: SharedString,
                      primary: bool,
                      theme: &Theme|
         -> gpui::Stateful<gpui::Div> {
            div()
                .id(id)
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .when(primary, |element| element.bg(theme.bg2))
                .text_size(px(10.))
                .text_color(if primary { theme.fg0 } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(label)
        };
        let mut card = div()
            .id(("control-card", position))
            .capture_any_mouse_down(cx.listener(move |this, _, _, _| {
                this.project_sessions.projects[session_index].session.agent_panel = focus_panel.clone();
            }))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(9.))
            .rounded(px(7.))
            .border_1()
            .border_color(if urgent { theme.err } else { theme.border })
            .bg(theme.bg0)
            .cursor_pointer()
            // Clicking the card body = immerse (buttons override this with stop_propagation).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.immerse_from_control(session_index, thread_index, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(agent_panel::activity_dot(
                        ("control-card-dot", position),
                        9.0,
                        item.color,
                        activity,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(item.title.clone()),
                    )
                    .when_some(item.branch.clone(), |element, branch| {
                        element.child(
                            div()
                                .flex_none()
                                .text_size(px(9.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(format!("⎇ {branch}"))),
                        )
                    })
                    // First card = the destination badge for ⏎.
                    .when(position == 0, |element| {
                        element.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.border)
                                .text_size(px(9.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("control.next_badge", "key" => keymap_core::keystroke_label("enter")))),
                        )
                    }),
            );
        card = match &item.kind {
            AttentionKind::Permission(permission) => {
                let mut buttons = div().flex().flex_wrap().gap(px(5.));
                for (option_index, _kind, label) in &permission.options {
                    let option_index = *option_index;
                    let panel = item.panel.clone();
                    buttons = buttons.child(
                        button(
                            ("control-perm", position * 8 + option_index),
                            label.clone(),
                            option_index == 0,
                            &theme,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation();
                                panel.update(cx, |panel, cx| {
                                    panel.respond_permission(thread_index, option_index, cx);
                                });
                                // The decision cleared the block, so the ledger moves to Working as well (turn end finalizes it).
                                this.transition_task_space(
                                    session_index,
                                    TaskPhase::Working,
                                    "permission_resolved",
                                    None,
                                    cx,
                                );
                                // Clear Captain recommendations for the resolved request (do not change the response itself, §5.5).
                                this.prune_captain_recommendations(cx);
                            }),
                        ),
                    );
                }
                let meta = SharedString::from(format!(
                    "{} {} · {}",
                    i18n::t!("control.waiting"),
                    elapsed_label(permission.waited_secs),
                    i18n::t!("control.files", "n" => permission.diff_files)
                ));
                // Captain recommendation, if any (FLEET §3.2 / §5.5): fetched by this request id, so no recommendation for a previous request appears.
                // Display only; button behavior is unchanged.
                let recommendation = self
                    .captain_recommendation_for(
                        &self.project_sessions.projects[session_index].task_space.id,
                        &permission.id,
                    )
                    .map(|recommendation| {
                        self.render_captain_recommendation(position, recommendation)
                    });
                card.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .child(SharedString::from(format!("「{}」", permission.title))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(9.5))
                        .text_color(theme.err)
                        .child(meta),
                )
                .children(recommendation)
                .child(buttons)
            }
            AttentionKind::Question(question) => card
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .child(SharedString::from(format!("「{}」", question.message))),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.err)
                        .child(SharedString::from(format!(
                            "{} {}",
                            i18n::t!("control.waiting"),
                            elapsed_label(question.waited_secs)
                        ))),
                )
                .child(
                    div().flex().gap(px(5.)).child(
                        button(
                            ("control-answer", position),
                            SharedString::from(i18n::t!("control.answer")),
                            true,
                            &theme,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.immerse_from_control(session_index, thread_index, window, cx);
                            }),
                        ),
                    ),
                ),
            AttentionKind::Failed { digest, tier2 } => card
                .when_some(digest.clone(), |element, digest| {
                    element.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .overflow_hidden()
                            .child(digest),
                    )
                })
                .children(tier2_line(tier2, &theme))
                .child(
                    div()
                        .flex()
                        .gap(px(5.))
                        // A task that is holding back its assignee after a setup failure (O20): retry or skip and start.
                        .when(self.task_waits_for_setup(session_index), |row| {
                            row.child(
                                button(
                                    ("control-retry-setup", position),
                                    SharedString::from(i18n::t!("control.retry_setup")),
                                    true,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.retry_task_setup(session_index, cx);
                                    }),
                                ),
                            )
                            .child(
                                button(
                                    ("control-skip-setup", position),
                                    SharedString::from(i18n::t!("control.skip_setup")),
                                    false,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.start_task_without_setup(session_index, cx);
                                    }),
                                ),
                            )
                        })
                        .when(!self.task_waits_for_setup(session_index), |row| {
                            row.child(
                                button(
                                    ("control-fix", position),
                                    SharedString::from(i18n::t!("control.fix_instruct")),
                                    true,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.immerse_from_control(
                                            session_index,
                                            thread_index,
                                            window,
                                            cx,
                                        );
                                    }),
                                ),
                            )
                        })
                        .child(
                            button(
                                ("control-discard", position),
                                SharedString::from(i18n::t!("control.discard")),
                                false,
                                &theme,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.transition_task_space(
                                        session_index,
                                        TaskPhase::Archived,
                                        "task_discarded",
                                        None,
                                        cx,
                                    );
                                }),
                            ),
                        ),
                ),
            AttentionKind::Review {
                phase,
                digest,
                tier2,
                blocked,
            } => {
                let phase = *phase;
                let space = self.project_sessions.projects[session_index]
                    .task_space
                    .id
                    .clone();
                let space_for_integrate = space.clone();
                let space_for_resolve = space.clone();
                // A task that conflicted during the integration dry run is asked to fix the conflict before integrating (O19).
                let conflicted =
                    phase == TaskPhase::MergeReady && self.task_conflicts(&space).is_some();
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.border)
                                .text_size(px(9.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(phase.as_str())),
                        )
                        .when_some(digest.clone(), |element, digest| {
                            element.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg1)
                                    .child(digest),
                            )
                        }),
                )
                // Reason integration was refused due to local changes in the integration space. File names matter, so wrap instead of truncating
                // (it does not fit on a summary line in the 256px sidebar, 2026-10-03).
                .when_some(blocked.clone(), |card, blocked| {
                    card.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warn)
                            .child(blocked),
                    )
                })
                .children(tier2_line(tier2, &theme))
                .child(
                    div()
                        .flex()
                        .gap(px(5.))
                        .when(conflicted, |element| {
                            element.child(
                                button(
                                    ("control-resolve", position),
                                    SharedString::from(i18n::t!("fleet.next_resolve")),
                                    true,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.ask_task_to_resolve_conflicts(
                                            space_for_resolve.clone(),
                                            cx,
                                        );
                                    }),
                                ),
                            )
                        })
                        .when(phase == TaskPhase::MergeReady, |element| {
                            element.child(
                                button(
                                    ("control-integrate", position),
                                    SharedString::from(i18n::t!("control.integrate")),
                                    true,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.integrate_task(space_for_integrate.clone(), cx);
                                    }),
                                ),
                            )
                        })
                        .when(phase != TaskPhase::MergeReady, |element| {
                            element.child(
                                button(
                                    ("control-radar", position),
                                    SharedString::from(i18n::t!("control.review")),
                                    true,
                                    &theme,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.review_task_for_merge(space.clone(), cx);
                                    }),
                                ),
                            )
                        })
                        .child(
                            button(
                                ("control-open", position),
                                SharedString::from(i18n::t!("control.open")),
                                false,
                                &theme,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.immerse_from_control(
                                        session_index,
                                        thread_index,
                                        window,
                                        cx,
                                    );
                                }),
                            ),
                        ),
                )
            }
            AttentionKind::DoneUnread { digest, tier2 } => {
                let panel = item.panel.clone();
                card.when_some(digest.clone(), |element, digest| {
                    element.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .overflow_hidden()
                            .child(digest),
                    )
                })
                .children(tier2_line(tier2, &theme))
                .child(
                    div()
                        .flex()
                        .gap(px(5.))
                        .child(
                            button(
                                ("control-ack", position),
                                SharedString::from(i18n::t!("control.confirm")),
                                true,
                                &theme,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_this, _, _window, cx| {
                                    cx.stop_propagation();
                                    // Confirmed Done→Idle transition (P3, herdr's done/idle distinction).
                                    panel.update(cx, |panel, cx| {
                                        panel.mark_done_seen(thread_index, cx);
                                    });
                                }),
                            ),
                        )
                        .child(
                            button(
                                ("control-open-done", position),
                                SharedString::from(i18n::t!("control.open")),
                                false,
                                &theme,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.immerse_from_control(
                                        session_index,
                                        thread_index,
                                        window,
                                        cx,
                                    );
                                }),
                            ),
                        ),
                )
            }
            AttentionKind::Proposal { proposal_id, .. } => {
                let proposal_id = proposal_id.clone();
                card.child(self.render_proposal_body(position, &proposal_id, cx))
            }
        };
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thread stopped by an elicitation question is caught by the same net as pending approvals (O12): ◐N (= Dock badge),
    /// the top of the needs-attention queue, the status bar waiting indicator, and an actionable toast. Previously it only made a sound and appeared nowhere.
    #[gpui::test]
    fn a_question_is_treated_like_a_permission_wait(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_question_attention_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            workspace.read_with(cx, |workspace, cx| workspace.attention_badge_count(cx)),
            0
        );

        workspace.update_in(cx, |workspace, _window, cx| {
            let panel = workspace.project_sessions.projects[0]
                .session
                .agent_panel
                .clone();
            panel.update(cx, |panel, cx| panel.debug_ask_question(cx));
        });
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            assert_eq!(
                workspace.attention_badge_count(cx),
                1,
                "pending questions count toward ◐N and the Dock badge"
            );
            let queue = workspace.control_attention_queue(cx);
            assert!(
                matches!(queue.first().map(|item| &item.kind), Some(AttentionKind::Question(card)) if card.message.as_ref() == "Which should we use for the buffer?"),
                "question card appears at the top of the needs-attention queue"
            );
            assert!(
                workspace.project_sessions.projects[0].session.waiting_thread.is_some(),
                "status bar waiting indicator"
            );
            let waiting = i18n::t!("agent.waiting_question");
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.contains(&waiting) && toast.action.is_some()),
                "actionable toast that jumps to the thread"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
