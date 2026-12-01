//! The Captain seat — **just an appointed ACP thread** (FLEET §5).
//!
//! Design (FLEET §5.1): the ledger holds the memory; **Captain is stateless** (easy to replace or restart).
//! - Appointment = `captain_agent` in settings.json (display name, `None` = unappointed; the principle of no default drift).
//! - Home = the "Captain" thread in IntegrationSpace's AgentPanel. It sits in a **seat** (`agent_panel::SeatPolicy`):
//!   only the Captain MCP tools (`mycoder mcp --captain`), and mycoder answers permission prompts by rule (§5.8).
//! - **Wakes are event-driven** (no resident polling, §5.3). What is passed is the **unread ledger**: where Captain has read up to is stored
//!   in the DB (`captain_cursors`); wake requests are batched for 2 seconds, then events after that position are sent as one message.
//!   The position advances only after the turn ends (if it fails mid-way, the same events are passed again).
//! - When the conversation grows too large, switch to a new conversation in the same tab (§5.6). The preamble (role, current state, recent decisions) carries over the context.
//! - Integrate requires radar clean + a **human gate** (Captain can only propose; see the permission table in §5.2). Cutting Tasks also
//!   happens after approval of the decomposition proposal (§5.5, `captain_proposals.rs`). Do not respond to pending approvals; just add a one-line recommendation
//!   (end of §5.5, `captain_recommendations.rs`).
//! - Auditing decisions = record the completion of a Captain turn as a `captain` event in task_events and news
//!   (round chip, NewsKind::Captain).

use crate::workspace::*;

/// The name of the Captain seat (`agent_panel::SeatPolicy::id`).
pub(crate) const CAPTAIN_SEAT: &str = "captain";
/// How long to batch wake requests (§5.3, folding consecutive transitions of the same Task into one message).
const CAPTAIN_WAKE_COALESCE: std::time::Duration = std::time::Duration::from_secs(2);
/// Maximum number of events per message (newest first; the rest can be read from `fleet_events`).
const CAPTAIN_WAKE_MAX_EVENTS: usize = 40;
/// Limit on unread events (so a long-dormant repository does not flood the message).
const CAPTAIN_EVENT_SCAN_CAP: i64 = 2000;
/// Conversation rotation: when context exceeds this percentage of the limit (§5.6).
const CAPTAIN_ROTATE_CONTEXT_PERCENT: u64 = 40;
/// Conversation rotation: after this many wakes since the last rotation.
const CAPTAIN_ROTATE_WAKES: u32 = 20;
/// Number of recent decisions to include in the preamble (§5.9).
const CAPTAIN_RECENT_DECISIONS: usize = 5;
/// Maximum digest length per line (characters).
const CAPTAIN_LINE_DIGEST_CHARS: usize = 160;

/// The display name of the Captain thread (reused by name within IntegrationSpace's panel).
/// Uses the same word as the Captain bar heading and the news attribution (`captain.title`).
pub(crate) fn captain_thread_name() -> String {
    i18n::t!("captain.title")
}

/// Candidate names for the Captain thread (a remnant of when each display language had its own name; unified to English only on 2026-11-26).
/// Names are saved user data, so matching checks all candidates.
pub(crate) fn captain_thread_names() -> Vec<String> {
    vec![captain_thread_name()]
}

/// Whether the name is a Captain thread name (across locales).
pub(crate) fn is_captain_thread_name(name: &str) -> bool {
    captain_thread_names().iter().any(|known| known == name)
}

/// Whether an event should be passed to Captain (§5.3). Intermediate progress such as working / planned, and Captain's own records (`captain` /
/// `captain_proposed`), and `tier2` are not passed (the status table and digest are enough). Newly created Tasks are passed (their id is needed).
fn is_captain_news(event: &storage::TaskEventRecord) -> bool {
    match event.kind.as_str() {
        "human_send" | "task_created" | "proposal_approved" | "proposal_rejected" => true,
        "phase_changed" => {
            let payload: serde_json::Value =
                serde_json::from_str(&event.payload).unwrap_or_default();
            let field = |key: &str| {
                payload
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            matches!(
                field("phase").as_str(),
                "blocked"
                    | "review_ready"
                    | "changes_requested"
                    | "merge_ready"
                    | "failed"
                    | "integrated"
                    | "archived"
            ) || field("reason") == "task_created"
        }
        _ => false,
    }
}

/// The body of one message (unread ledger entries, oldest first, one per line, at most 40 from the newest end). Empty if there is nothing to pass.
pub(crate) fn captain_wake_lines(events: &[storage::RepositoryEvent]) -> Vec<String> {
    let news: Vec<&storage::RepositoryEvent> = events
        .iter()
        .filter(|event| is_captain_news(&event.event))
        .collect();
    let omitted = news.len().saturating_sub(CAPTAIN_WAKE_MAX_EVENTS);
    let mut lines = Vec::with_capacity(news.len() - omitted + 1);
    if omitted > 0 {
        lines.push(i18n::t!("captain.wake_omitted", "n" => omitted));
    }
    lines.extend(
        news.iter()
            .skip(omitted)
            .map(|event| captain_event_line(event)),
    );
    lines
}

/// Turn one ledger entry into a line Captain can use for decisions (`#sequence Task-id title: what happened`).
/// Always include the Task id (used as the target of `fleet_send` / `fleet_spawn_agent`).
fn captain_event_line(event: &storage::RepositoryEvent) -> String {
    let payload: serde_json::Value = serde_json::from_str(&event.event.payload).unwrap_or_default();
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let titles = |key: &str| {
        payload
            .get(key)
            .and_then(serde_json::Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default()
    };
    let detail = match event.event.kind.as_str() {
        "phase_changed" if text("reason") == "task_created" => i18n::t!("captain.line_created"),
        "phase_changed" => {
            let digest: String = text("digest")
                .chars()
                .take(CAPTAIN_LINE_DIGEST_CHARS)
                .collect();
            if digest.is_empty() {
                format!("→ {}", text("phase"))
            } else {
                format!("→ {} — {digest}", text("phase"))
            }
        }
        "human_send" => i18n::t!("captain.line_human_send", "text" => text("text")),
        "task_created" => i18n::t!("captain.line_created"),
        "proposal_approved" => i18n::t!(
            "captain.line_approved",
            "approved" => titles("approved"),
            "skipped" => titles("skipped"),
        ),
        "proposal_rejected" => i18n::t!("captain.line_rejected"),
        other => other.to_string(),
    };
    let title = event
        .title
        .as_deref()
        .map(|title| format!(" {title}"))
        .unwrap_or_default();
    format!(
        "#{} {}{title}: {detail}",
        event.event.id, event.event.task_id
    )
}

/// Whether to rotate the conversation (§5.6). For agents whose limit is unknown (0), decide by count only.
fn should_rotate_captain(tokens_used: u32, tokens_max: u32, wakes_since_rotation: u32) -> bool {
    let over_context = tokens_max > 0
        && u64::from(tokens_used) * 100 >= u64::from(tokens_max) * CAPTAIN_ROTATE_CONTEXT_PERCENT;
    over_context || wakes_since_rotation >= CAPTAIN_ROTATE_WAKES
}

impl Workspace {
    /// A request to wake Captain (event-driven, §5.3). Does nothing if unappointed. After batching for 2 seconds,
    /// pass the unread ledger as one message (no wake if there is nothing to pass).
    pub(crate) fn request_captain_wake(&mut self, repository: &str, cx: &mut Context<Self>) {
        if settings::get(cx).captain_agent.is_none() {
            return;
        }
        if !self
            .chrome
            .captain_wake_scheduled
            .insert(repository.to_string())
        {
            return; // already batching
        }
        let repository = repository.to_string();
        cx.spawn(async move |workspace, cx| {
            cx.background_executor().timer(CAPTAIN_WAKE_COALESCE).await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.chrome.captain_wake_scheduled.remove(&repository);
                workspace.deliver_captain_unread(&repository, cx);
            });
        })
        .detach();
    }

    /// Wake from a Task's slot (most callers only have a session index).
    pub(crate) fn wake_captain(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let Some(repository) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.repository_key().to_string())
        else {
            return;
        };
        self.request_captain_wake(&repository, cx);
    }

    /// Wake for Blocked uses a 15s threshold (same as worry): wake if still Blocked after 15 seconds.
    /// If a human approves immediately, do not wake Captain (save attention). The wake message includes, in addition to the unread ledger,
    /// the current pending approval request (with its `permission_id`) and a note that "you may return a one-line recommendation via `fleet_recommend`, but do not answer":
    /// (§5.5, [`Self::send_captain_wake`]).
    pub(crate) fn wake_captain_for_blocked(
        &mut self,
        session_index: usize,
        cx: &mut Context<Self>,
    ) {
        if settings::get(cx).captain_agent.is_none() {
            return;
        }
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(15))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                let still_blocked = workspace
                    .project_sessions
                    .sessions
                    .get(session_index)
                    .is_some_and(|session| {
                        session
                            .agent_panel
                            .read(cx)
                            .statuses()
                            .iter()
                            .any(|status| status.activity == agent_panel::ThreadActivity::Blocked)
                    });
                if still_blocked {
                    workspace.wake_captain(session_index, cx);
                }
            });
        })
        .detach();
    }

    /// The slot of this repository's integration target (Captain's home). Even if several slots are treated as integration targets, use the main worktree
    /// (the same one as the sidebar / + Task, see O21's `integration_slot_for`).
    pub(crate) fn captain_integration_index(&self, repository: &str) -> Option<usize> {
        self.integration_slot_for(repository)
    }

    /// The rules for the Captain seat (§5.8).
    fn captain_seat_policy(&self, integration: usize) -> Option<agent_panel::SeatPolicy> {
        let slot = self.project_sessions.projects.get(integration)?;
        let exe = std::env::current_exe().ok()?;
        let root = slot.worktree.root().display().to_string();
        Some(agent_panel::SeatPolicy {
            id: CAPTAIN_SEAT,
            mcp_servers: vec![acp_client::mcp::McpServerConfig {
                name: "mycoder".to_string(),
                source: acp_client::mcp::McpSource::Mycoder,
                enabled: true,
                transport: acp_client::mcp::McpTransport::Stdio {
                    command: exe.display().to_string(),
                    args: vec!["mcp".to_string(), "--captain".to_string(), root],
                    env: std::collections::BTreeMap::new(),
                },
            }],
            allowed_tools: CAPTAIN_MCP_TOOLS
                .iter()
                .map(|tool| tool.to_string())
                .collect(),
            denied_notice: i18n::t!("captain.seat_denied"),
            violation_notice: i18n::t!("captain.seat_violation"),
        })
    }

    /// Prepare the Captain thread's seat (look up by seat, then by name; create if absent). Attach the seat rules and preamble.
    /// If the Captain's agent was changed, rename the previous Captain and retire it to an ordinary thread, then create a new seat
    /// (the previous conversation remains; see the rotation in §5.7). `None` if unappointed or if the integration target has no panel.
    pub(crate) fn ensure_captain_thread(
        &mut self,
        integration: usize,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<AgentPanel>, usize)> {
        let agent = settings::get(cx).captain_agent.clone()?;
        let repository = self
            .project_sessions
            .projects
            .get(integration)?
            .repository_key()
            .to_string();
        let panel = self
            .project_sessions
            .sessions
            .get(integration)?
            .fleet_agents
            .first()?
            .clone();
        let seat = self.captain_seat_policy(integration);
        let context = self.captain_context(&repository, cx);
        let names = captain_thread_names();
        let index = panel.update(cx, |panel, cx| {
            let existing = panel
                .seat_thread(CAPTAIN_SEAT)
                .or_else(|| names.iter().find_map(|name| panel.thread_index_named(name)));
            if let Some(existing) = existing {
                let current = panel.thread_agent(existing).unwrap_or_default();
                if current.as_ref() != agent.as_str() {
                    panel.retire_seat_thread(
                        existing,
                        i18n::t!("captain.retired_name", "agent" => current.as_ref()),
                        cx,
                    );
                }
            }
            // Do not change the visible tab (a wake must not steal the conversation the human is viewing). Bringing it forward is up to ⌘0.
            let index = panel.seat_thread(CAPTAIN_SEAT).unwrap_or_else(|| {
                panel.ensure_named_thread_quietly(&captain_thread_name(), &names, &agent, cx)
            });
            if let Some(seat) = seat {
                panel.assign_seat(index, seat, cx);
            }
            panel.set_prompt_context(index, context);
            index
        });
        Some((panel, index))
    }

    /// Read the unread ledger and, if there is something to pass, send it as one message to Captain (§5.3). While Captain is running,
    /// do not overlap ([`Self::finish_captain_turn`] checks for a continuation when the turn ends).
    fn deliver_captain_unread(&mut self, repository: &str, cx: &mut Context<Self>) {
        if settings::get(cx).captain_agent.is_none()
            || self.chrome.captain_inflight.contains_key(repository)
            || self.captain_integration_index(repository).is_none()
        {
            return; // if the integration target is not open, it arrives when opened (do not advance the position)
        }
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        let repository = repository.to_string();
        cx.spawn(async move |workspace, cx| {
            let reader = storage.clone();
            let key = repository.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let cursor = match reader.load_captain_cursor(&key)? {
                        Some(cursor) => cursor,
                        None => {
                            // First appointment: start from the end at that point (do not pass the entire history).
                            let latest = reader.latest_task_event_id()?;
                            reader.save_captain_cursor(&key, latest)?;
                            latest
                        }
                    };
                    reader.load_repository_events_since(&key, cursor, CAPTAIN_EVENT_SCAN_CAP)
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                let events = match loaded {
                    Ok(events) => events,
                    Err(error) => {
                        eprintln!("cannot read the ledger to pass to Captain: {error:#}");
                        return;
                    }
                };
                let Some(last) = events.last().map(|event| event.event.id) else {
                    return; // nothing unread
                };
                let lines = captain_wake_lines(&events);
                if lines.is_empty() {
                    // Only intermediate progress: advance the position without waking (so the same lines are not read again next time).
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(error) = storage.save_captain_cursor(&repository, last) {
                                eprintln!("cannot save Captain's read position: {error:#}");
                            }
                        })
                        .detach();
                    return;
                }
                workspace.send_captain_wake(&repository, lines, last, cx);
            });
        })
        .detach();
    }

    /// Send one message to Captain. Rotate the conversation first if needed (§5.6). Does not steal the visible tab.
    fn send_captain_wake(
        &mut self,
        repository: &str,
        lines: Vec<String>,
        last_event_id: i64,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.captain_inflight.contains_key(repository) {
            return;
        }
        let Some(integration) = self.captain_integration_index(repository) else {
            return;
        };
        let Some((panel, index)) = self.ensure_captain_thread(integration, cx) else {
            return;
        };
        if panel.read(cx).thread_busy(index) {
            return; // talking with a human; check for a continuation when the turn ends
        }
        let wakes = self
            .chrome
            .captain_wakes_since_rotation
            .get(repository)
            .copied()
            .unwrap_or(0);
        let (tokens_used, tokens_max) = panel.read(cx).thread_tokens(index);
        if should_rotate_captain(tokens_used, tokens_max, wakes)
            && panel.update(cx, |panel, cx| {
                panel.rotate_thread_session(index, i18n::t!("captain.rotated"), cx)
            })
        {
            self.chrome
                .captain_wakes_since_rotation
                .insert(repository.to_string(), 0);
        }
        *self
            .chrome
            .captain_wakes_since_rotation
            .entry(repository.to_string())
            .or_insert(0) += 1;
        self.chrome
            .captain_inflight
            .insert(repository.to_string(), last_event_id);
        let mut message = format!("{}\n{}", i18n::t!("captain.wake_header"), lines.join("\n"));
        // Current pending approval (§5.5): guidance for the recommendation tool and the id of each request (current state not kept in the ledger, so added here).
        let waiting = self.captain_permission_lines(repository, cx);
        if !waiting.is_empty() {
            message.push_str("\n\n");
            message.push_str(&i18n::t!("captain.recommend_wake_header"));
            message.push('\n');
            message.push_str(&waiting.join("\n"));
        }
        // Send it as a mycoder notice, not a human utterance (in the transcript it appears as a gray card reading "event - 14:05 (ledger)",
        // distinguishable across restarts and replays, FLEET §3.6).
        let source = i18n::t!("captain.ledger_source");
        panel.update(cx, |panel, cx| {
            panel.send_auto_prompt_to(index, &source, message, cx)
        });
        cx.notify();
    }

    /// A Captain turn has ended (§5.3). If a message was passed, record that position as read in the DB,
    /// then continue checking for unread events (those that arrived during execution). A failed turn does not advance the position (the next natural wake passes
    /// the same events again, so repeated failures do not cause a wake loop).
    pub(crate) fn finish_captain_turn(
        &mut self,
        session_index: usize,
        succeeded: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.repository_key().to_string())
        else {
            return;
        };
        let inflight = self.chrome.captain_inflight.remove(&repository);
        if !succeeded {
            return;
        }
        if let (Some(last), Some(storage)) = (inflight, self.persistence.storage.clone()) {
            let key = repository.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.save_captain_cursor(&key, last) {
                        eprintln!("cannot save Captain's read position: {error:#}");
                    }
                })
                .detach();
        }
        self.request_captain_wake(&repository, cx);
    }

    /// At startup: in a repository where Captain is appointed and the integration target is open, wake once if there are unread events (§5.3).
    pub(crate) fn resume_captains(&mut self, cx: &mut Context<Self>) {
        if settings::get(cx).captain_agent.is_none() {
            return;
        }
        let repositories: Vec<String> = self
            .project_sessions
            .projects
            .iter()
            .filter(|slot| slot.task_space.is_integration())
            .map(|slot| slot.repository_key().to_string())
            .collect();
        for repository in repositories {
            self.request_captain_wake(&repository, cx);
        }
    }

    /// Audit of Captain turn completion (§5.6): record the decision as a `captain` event in the ledger + news.
    /// The round chip in news (NewsKind::Captain) marks a "Captain statement". Recent decisions are kept per repository
    /// and passed in the preamble even after conversation rotation (§5.9).
    pub(crate) fn record_captain_decision(
        &mut self,
        session_index: usize,
        color: Hsla,
        digest: Option<&SharedString>,
        summary: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let text = digest.cloned().unwrap_or_else(|| summary.clone());
        if let Some(repository) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.repository_key().to_string())
        {
            let recent = self.chrome.captain_recent.entry(repository).or_default();
            recent.push_back(text.to_string());
            while recent.len() > CAPTAIN_RECENT_DECISIONS {
                recent.pop_front();
            }
        }
        self.push_news(
            NewsKind::Captain,
            color,
            SharedString::from(i18n::t!("captain.title")),
            text.clone(),
            None,
        );
        if let Some(storage) = self.persistence.storage.clone() {
            let payload = serde_json::json!({ "text": text.as_ref() }).to_string();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.append_task_event("captain", "captain", &payload) {
                        eprintln!("cannot record Captain's decision: {error:#}");
                    }
                })
                .detach();
        }
        cx.notify();
    }
}

impl Workspace {
    /// Preamble for the Captain thread (role + status table + recent decisions, §5.9). It is prepended not only to ledger events but also
    /// **to messages the human writes directly to Captain** (§5.3 "utterance + current state"). Without it,
    /// a Captain started by a human would not know its role and would act like an ordinary agent.
    pub(super) fn captain_context(&self, repository: &str, cx: &App) -> String {
        let role = i18n::t!("captain.role");
        let facts = self.captain_facts(repository, cx);
        let mut context = format!("{role}\n{}\n{facts}\n", i18n::t!("captain.facts"));
        if let Some(recent) = self
            .chrome
            .captain_recent
            .get(repository)
            .filter(|recent| !recent.is_empty())
        {
            context.push_str(&i18n::t!("captain.recent"));
            context.push('\n');
            for decision in recent {
                context.push_str("- ");
                context.push_str(decision);
                context.push('\n');
            }
        }
        context
    }

    /// After a human writes to Captain, refresh the status table for the next turn (do not leave it as the snapshot from when ⌘0 was opened).
    pub(super) fn refresh_captain_context(
        &self,
        session_index: usize,
        panel: &Entity<AgentPanel>,
        thread: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(session_index) else {
            return;
        };
        if !slot.task_space.is_integration() {
            return;
        }
        let context = self.captain_context(slot.repository_key(), cx);
        panel.update(cx, |panel, _| {
            if let Some(index) = panel.thread_index_named(thread) {
                panel.set_prompt_context(index, context);
            }
        });
    }

    pub(super) fn captain_facts(&self, repository: &str, cx: &App) -> String {
        self.project_sessions
            .projects
            .iter()
            .enumerate()
            .filter(|(_, slot)| {
                slot.repository_key() == repository && !slot.task_space.is_integration()
            })
            .map(|(index, slot)| {
                let statuses = self.project_sessions.sessions[index].agent_statuses(cx);
                let digest = statuses
                    .iter()
                    .filter_map(|(_, _, status)| status.digest.as_deref())
                    .collect::<Vec<_>>()
                    .join(" / ");
                format!(
                    "{} | {} | {} | {}",
                    slot.task_space.id.0,
                    slot.task_space.title,
                    slot.task_space.phase.as_str(),
                    digest
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A human wrote directly to a Task (intervention, §5.4): push `human_send` (verbatim) to the ledger and add it to the news.
    /// Do not wake Captain on its own (it rides along as unread ledger content on the next wake).
    pub(super) fn record_human_send(
        &mut self,
        index: usize,
        thread: &SharedString,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let slot = &self.project_sessions.projects[index];
        if slot.task_space.is_integration() {
            return;
        }
        let id = slot.task_space.id.0.clone();
        let title = slot.task_space.title.clone();
        let color = slot.color;
        self.push_news(
            NewsKind::HumanSend,
            color,
            title,
            text.to_string().into(),
            Some(SpaceId(id.clone())),
        );
        if let Some(storage) = self.persistence.storage.clone() {
            let payload = serde_json::json!({"thread": thread.as_ref(), "text": text}).to_string();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.append_task_event(&id, "human_send", &payload) {
                        eprintln!("human_send: {error:#}");
                    }
                })
                .detach();
        }
        cx.notify();
    }
}

impl Workspace {
    /// The "Appoint Captain" surface in the bridge conversation pane (shown when unappointed and ⌘0 / the ⚑ tab / the Captain bar is clicked).
    /// Appointment = simply writing a display name to the `captain_agent` setting (§5.7). Without UI here, hand-editing settings.json would be the only
    /// entry point, making Captain effectively unusable (user report of 2026-09-20).
    pub(super) fn render_captain_appoint(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let agents = acp_client::authenticated_agent_labels();
        let mut choices = div().flex().flex_wrap().gap(px(8.));
        for (index, agent) in agents.iter().enumerate() {
            let label = agent.to_string();
            choices = choices.child(
                div()
                    .id(("captain-appoint", index))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .h(px(30.))
                    .px(px(12.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.bg2)
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .cursor_pointer()
                    .hover(|style| style.border_color(accent))
                    .child(agent_panel::agent_badge(label.as_str(), 14.0))
                    .child(SharedString::from(label.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            let result = settings::set_user_value(
                                cx,
                                "captain_agent",
                                serde_json::Value::String(label.clone()),
                            );
                            // If writing fails (e.g. settings.json cannot be read), show the reason and stay on the appointment surface.
                            if result.is_err() {
                                this.report_settings_save(result, cx);
                                return;
                            }
                            this.chrome.captain_appointing = false;
                            this.focus_captain(&FocusCaptain, window, cx);
                        }),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(14.))
            .px(px(28.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(15.))
                    .text_color(theme.fg0)
                    .child(div().text_color(accent).child("⚑"))
                    .child(SharedString::from(i18n::t!("captain.appoint_title"))),
            )
            .child(
                div()
                    .max_w(px(560.))
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("captain.appoint_body"))),
            )
            .child(if agents.is_empty() {
                div()
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("captain.appoint_no_agent")))
                    .into_any_element()
            } else {
                choices.into_any_element()
            })
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("captain.human_gate"))),
            )
            .into_any_element()
    }

    /// The bridge's side pane: Captain's decision log (only the Captain rows from news, in chronological order).
    pub(super) fn render_captain_log(&self) -> gpui::AnyElement {
        let mut log = div()
            .id("captain-log")
            .size_full()
            .overflow_y_scroll()
            .p(px(12.));
        let mut empty = true;
        for item in self
            .notifications
            .news
            .iter()
            .filter(|item| item.kind == NewsKind::Captain)
        {
            empty = false;
            log = log.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .py(px(5.))
                    .text_size(px(12.))
                    .text_color(self.theme.fg1)
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(self.theme.fg2)
                            .child(SharedString::from(agent_panel::relative_time_label(
                                item.at_ms,
                            ))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(theme_core::claude_bullet())
                            .child("✳"),
                    )
                    .child(div().flex_1().min_w_0().child(item.text.clone())),
            );
        }
        if empty {
            log = log.child(
                div()
                    .text_size(px(12.))
                    .text_color(self.theme.fg2)
                    .child(SharedString::from(i18n::t!("captain.log_empty"))),
            );
        }
        log.into_any_element()
    }

    /// Number of entries in Captain's decision log (shown with the pane bar toggle).
    pub(super) fn captain_log_count(&self) -> usize {
        self.notifications
            .news
            .iter()
            .filter(|item| item.kind == NewsKind::Captain)
            .count()
    }

    /// The token shown in the Captain bar (context usage of the Captain thread, same amount as at the right edge of a Task row, §5.6).
    /// `None` (not shown) when unappointed, the integration target is not open, or the Captain thread does not exist yet. Captain lives in the integration target,
    /// so it does not appear in Task rows and is counted once here. Called from render, so only look it up; do not create it.
    pub(super) fn captain_tokens(&self, cx: &App) -> Option<u32> {
        settings::get(cx).captain_agent.as_ref()?;
        let repository = self.fleet_repository_key()?;
        let integration = self.captain_integration_index(&repository)?;
        let panel = self
            .project_sessions
            .sessions
            .get(integration)?
            .fleet_agents
            .first()?
            .read(cx);
        let thread = panel.seat_thread(CAPTAIN_SEAT).or_else(|| {
            captain_thread_names()
                .iter()
                .find_map(|name| panel.thread_index_named(name))
        })?;
        Some(panel.thread_tokens(thread).0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        id: i64,
        task: &str,
        kind: &str,
        payload: serde_json::Value,
        title: Option<&str>,
    ) -> storage::RepositoryEvent {
        storage::RepositoryEvent {
            event: storage::TaskEventRecord {
                id,
                task_id: task.to_string(),
                kind: kind.to_string(),
                payload: payload.to_string(),
                created_at: 0,
            },
            title: title.map(str::to_string),
        }
    }

    /// Captain's role text does not list tools (MCP tools carry their own descriptions, §5.9). Instead it has
    /// "propose", "humans approve", and "do not edit".
    #[test]
    fn role_prompt_speaks_of_proposals_not_shell_commands() {
        let role = i18n::translate("captain.role");
        assert!(role.contains("fleet_propose_tasks"), "{role}");
        assert!(
            !role.contains("fleet create"),
            "does not mention the shell CLI: {role}"
        );
        assert!(
            !role.contains("%{exe}"),
            "does not embed an executable path: {role}"
        );
    }

    /// Pass only events needed for decisions (§5.3). Drop intermediate progress and Captain's own records; always include the Task id.
    #[test]
    fn wake_lines_keep_what_the_captain_needs() {
        let events = vec![
            event(
                1,
                "space-a",
                "phase_changed",
                serde_json::json!({"phase": "working"}),
                Some("rope"),
            ),
            event(
                2,
                "space-a",
                "phase_changed",
                serde_json::json!({"phase": "planned", "reason": "task_created"}),
                Some("rope"),
            ),
            event(
                3,
                "space-a",
                "phase_changed",
                serde_json::json!({"phase": "review_ready", "digest": "replaced with ropey"}),
                Some("rope"),
            ),
            event(
                4,
                "space-a",
                "tier2",
                serde_json::json!({"text": "summary"}),
                Some("rope"),
            ),
            event(
                5,
                "space-a",
                "human_send",
                serde_json::json!({"thread": "rope", "text": "tests too"}),
                Some("rope"),
            ),
            event(
                6,
                "proposal-1",
                "captain_proposed",
                serde_json::json!([]),
                None,
            ),
            event(
                7,
                "proposal-1",
                "proposal_approved",
                serde_json::json!({"approved": ["division"], "skipped": ["README"]}),
                None,
            ),
            event(
                8,
                "captain",
                "captain",
                serde_json::json!({"text": "watch"}),
                None,
            ),
        ];
        let lines = captain_wake_lines(&events);
        assert_eq!(lines.len(), 4, "{lines:#?}");
        assert!(
            lines[0].starts_with("#2 space-a rope:"),
            "pass created Tasks with their ids: {}",
            lines[0]
        );
        assert!(lines[1].contains("review_ready") && lines[1].contains("replaced with ropey"));
        assert!(lines[2].contains("tests too"));
        assert!(
            lines[3].starts_with("#7 proposal-1:")
                && lines[3].contains("division")
                && lines[3].contains("README")
        );
    }

    #[test]
    fn wake_lines_keep_the_newest_and_say_how_many_were_left_out() {
        let events: Vec<_> = (1..=45)
            .map(|id| {
                event(
                    id,
                    "space-a",
                    "human_send",
                    serde_json::json!({"text": format!("{id}")}),
                    Some("t"),
                )
            })
            .collect();
        let lines = captain_wake_lines(&events);
        assert_eq!(lines.len(), CAPTAIN_WAKE_MAX_EVENTS + 1);
        assert!(lines[0].contains('5'), "omitted count first: {}", lines[0]);
        assert!(
            lines[1].starts_with("#6 "),
            "40 newest entries: {}",
            lines[1]
        );
        assert!(lines.last().is_some_and(|line| line.starts_with("#45 ")));
    }

    #[test]
    fn the_captain_rotates_on_a_full_context_or_after_many_wakes() {
        assert!(!should_rotate_captain(10_000, 200_000, 0));
        assert!(should_rotate_captain(80_000, 200_000, 0), "rotate at 40%");
        assert!(should_rotate_captain(0, 200_000, CAPTAIN_ROTATE_WAKES));
        assert!(
            !should_rotate_captain(900_000, 0, 1),
            "if the limit is unknown, decide by count only"
        );
    }
}
