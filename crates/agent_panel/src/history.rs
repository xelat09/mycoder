//! history — Panel side of session history (O15).
//!
//! 1. **Open and continue agent's past conversations** — History view (workspace) is [`AgentPanel::list_agent_sessions`]
//!    to list and [`AgentPanel::open_agent_session`] opens the selected conversation as a new thread. woke up
//!    Session resumes at `session/load` and plays history (`AgentEvent::HistoryReplayed`) as transcript
//!    Load ([`entries_from_replay`]). **Do not send prompt**. Add a thread to the DB when it opens, and if the load is successful
//!    Since the conversation ID is written, it will appear in the history as a thread of mycoder (it will disappear from the list as a duplicate)
//! 2. **Jump to full text search match** — [`AgentPanel::open_thread_at_turn`] reads and opens the matching turn
//!    ([`AgentPanel::reveal_transcript_match`] of `search.rs` for emphasis and alignment)
//! 3. **Continue in a new session (handoff)** — An escape route when the context window bulges. Preface with the main points of the current conversation
//!    to start a new session in the same tab ([`AgentPanel::continue_in_new_session`]). Preface is
//!    **Do not summarize**: Mechanically extract the most recent interactions and what the person asked ([`handoff_preamble`]).
//!    If you use child processes such as `claude -p` for summarization, charges will be incurred.
//! 4. **Thread right-click menu** (Rename / Continue in new session / Close)

use super::*;
use acp_client::history::ReplayItem;
use std::collections::HashSet;

/// Upper limit on the number of "agent's past conversations" that the history view reads as a list.
pub const AGENT_SESSION_LIMIT: usize = 100;

/// The number of "things people asked for" to be included in the preface (from the most recent) and the maximum length (in characters) of one.
const HANDOFF_REQUESTS: usize = 8;
const HANDOFF_REQUEST_CHARS: usize = 400;
/// The number of "recent conversations" (human utterances and agent body) to include in the preface and the maximum length (in characters) of one.
const HANDOFF_RECENT_ENTRIES: usize = 6;
const HANDOFF_RECENT_CHARS: usize = 1_500;
/// Upper limit for "edited files" to be listed in the preface.
const HANDOFF_FILES: usize = 20;

/// Leading text of titles from conversations mycoder's helper tasks asked the agent CLI for
/// (summaries, naming, inline edits, command generation, ...). They also appear in `session/list`,
/// so the history view hides sessions starting with these prefixes. Only the prefix is compared
/// because agents may truncate the title. A custom `commit_message_prompt` setting opens helper
/// conversations too, so its prefix is included (the built-in is already in [`project::helper_prompts`]).
pub(crate) fn helper_session_prefixes(cx: &App) -> Vec<String> {
    const PREFIX_CHARS: usize = 16;
    let mut prompts: Vec<String> = project::helper_prompts()
        .iter()
        .map(|prompt| prompt.to_string())
        .collect();
    prompts
        .push(project::commit_message_prompt(&settings::get(cx).commit_message_prompt).to_string());
    for key in ["agent.summary_prompt", "control.summary_prompt"] {
        prompts.push(i18n::translate(key));
    }
    let mut prefixes: Vec<String> = prompts
        .iter()
        .map(|prompt| prompt.trim().chars().take(PREFIX_CHARS).collect::<String>())
        .filter(|prefix| !prefix.is_empty())
        .collect();
    prefixes.sort();
    prefixes.dedup();
    prefixes
}

/// List responses → "Agent's past conversations" displayed in history view: Conversations that mycoder already has (`known`),
/// Conversations that mycoder requested from CLI for his own business ([`helper_session_prefixes`]) - Excluding duplicates, in order of newest
/// Up to [`AGENT_SESSION_LIMIT`] items.
pub fn fresh_agent_sessions(
    listed: Vec<AgentSessionSummary>,
    known: &HashSet<String>,
    cx: &App,
) -> Vec<AgentSessionSummary> {
    acp_client::history::fresh_sessions(
        listed,
        known,
        &helper_session_prefixes(cx),
        AGENT_SESSION_LIMIT,
    )
}

/// Right-click menu for thread tab (list row).
pub(crate) struct ThreadMenu {
    /// Position of the target thread (at the time of opening).
    pub(crate) index: usize,
    /// The pressed location (window coordinates). It will be on the top left of the menu.
    pub(crate) position: gpui::Point<Pixels>,
}

impl AgentPanel {
    /// Agents listed by the history view (agents of the thread you are currently viewing; default if not present).
    pub fn history_agent(&self, cx: &App) -> SharedString {
        self.threads
            .get(self.active)
            .map(|thread| thread.agent.clone())
            .unwrap_or_else(|| default_agent_name(cx))
    }

    /// Conversation IDs owned by open threads (including those that have not been written to the DB yet).
    pub fn open_session_ids(&self) -> Vec<String> {
        self.threads
            .iter()
            .filter_map(|thread| thread.acp_session_id.clone())
            .collect()
    }

    /// List past conversations of `agent` in the destination project (call only when history view is opened, do not poll).
    /// Wake up only one agent for the list, read `session/list` and fold it. command resolution too
    /// Do this in the background (because the remote requires SSH round trips). For Chat, unspecified addressee, or unknown agent, please contact `None`.
    pub fn list_agent_sessions(
        &self,
        agent: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Task<anyhow::Result<SessionListing>>> {
        if self.chat_mode {
            return None;
        }
        let cwd = self.dest_cwd.clone()?;
        let kind = settings::agent_by_label(cx, agent)?;
        let host = self.dest_host.clone();
        let agent_override = agent_server_override(kind.id(), cx);
        let registry = acp_client::registry::load_cached();
        let not_installed = i18n::t!("agent.err_no_acp");
        Some(cx.background_executor().spawn(async move {
            let command = kind
                .resolve_command_on(
                    host.as_ref(),
                    cwd.clone(),
                    agent_override.as_ref(),
                    registry.as_ref(),
                )?
                .ok_or_else(|| anyhow::anyhow!(not_installed))?;
            acp_client::history::list_sessions_on(host, command, cwd, AGENT_SESSION_LIMIT).await
        }))
    }

    /// Open a past conversation on the agent side (one with `session/list`) as a new thread and open it with `session/load`.
    /// Resume. The played history will be stored in the transcript as soon as it is received (`AgentEvent::HistoryReplayed`).
    /// Just switch if the same conversation is already open. Returns the position of the opened thread (None for Chat and unknown agents).
    pub fn open_agent_session(
        &mut self,
        agent: &str,
        session: &AgentSessionSummary,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.chat_mode {
            return None;
        }
        if let Some(index) = self.threads.iter().position(|thread| {
            thread.acp_session_id.as_deref() == Some(session.session_id.as_str())
        }) {
            self.switch_thread(index, cx);
            return Some(index);
        }
        settings::agent_by_label(cx, agent)?;
        let index = self.threads.len();
        let name = session
            .title
            .as_deref()
            .and_then(agent_title_for_tab)
            .unwrap_or_else(|| SharedString::from(i18n::t!("agent.history_untitled_session")));
        let mut thread = Thread::empty(name, index);
        thread.agent = SharedString::from(agent.to_string());
        apply_agent_sticky(&mut thread, cx);
        thread.acp_session_id = Some(session.session_id.clone());
        thread.replay_pending = true;
        thread.last_input_at_ms = session.updated_at_ms;
        thread.session_note = Some(SharedString::from(i18n::t!("agent.history_loading")));
        self.save_active_draft(cx);
        self.threads.push(thread);
        self.active = index;
        self.renaming = None;
        let color = self.active_color();
        self.composer.update(cx, |composer, cx| {
            composer.set_plain_text("", cx);
            composer.set_accent(color, cx);
        });
        self.reset_transcript_list(true);
        self.refresh_transcript_search(cx);
        // Load the thread into the DB first (it will then appear in the history as a mycoder thread). Conversation id is load
        // Write when successful (`SessionStarted`) — Don't hide failed conversations from the list as "mycoder conversations".
        self.persist_thread(index);
        // Wake up without waiting for transmission = playback will be immediately lined up with transcript (prompt will not be sent).
        match self.session_cwd(index) {
            Some(cwd) => match self.start_session(index, cwd, cx) {
                Ok((command_tx, serial, usage_key)) => {
                    if let Some(thread) = self.threads.get_mut(index) {
                        thread.command_tx = Some(command_tx);
                        thread.session_serial = serial;
                        thread.usage_key = Some(usage_key);
                        thread.session_lost = false;
                    }
                }
                Err(message) => self.fail_turn(index, &message, cx),
            },
            None => self.fail_turn(index, &i18n::t!("agent.err_no_project"), cx),
        }
        self.sync_running_registry(cx);
        cx.notify();
        Some(index)
    }

    /// Open thread from full text search match. Matched turn (`turn_id`) is outside of the most recent [`RESTORED_TURNS`]
    /// Expand the number to be read so that even if there is, it will fit in the transcript (leave a little space before it). Switch if open.
    #[allow(clippy::too_many_arguments)]
    pub fn open_thread_at_turn(
        &mut self,
        id: &str,
        name: &str,
        color_index: usize,
        created_at_ms: i64,
        last_input_at_ms: Option<i64>,
        turn_id: i64,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let turn_limit = match self
            .storage
            .as_ref()
            .map(|storage| storage.count_turns_since(id, turn_id))
        {
            Some(Ok(count)) => (count + 10).max(RESTORED_TURNS),
            Some(Err(error)) => {
                eprintln!("Unable to count the position of matching utterances (open only the most recent): {error:#}");
                RESTORED_TURNS
            }
            None => RESTORED_TURNS,
        };
        self.open_stored_thread(
            id,
            name,
            color_index,
            created_at_ms,
            last_input_at_ms,
            turn_limit,
            cx,
        )
    }

    /// Can I use "Continue in new session" now: There is a conversation and it is not running, waiting for approval, or waiting for a reply.
    pub fn can_continue_in_new_session(&self, index: usize) -> bool {
        self.threads.get(index).is_some_and(|thread| {
            !thread.running
                && thread.pending_permission.is_none()
                && thread.pending_elicitation.is_none()
                && thread
                    .entries
                    .iter()
                    .any(|entry| matches!(entry, Entry::User(_) | Entry::Agent(_)))
        })
    }

    /// Continue (handoff) in a new session. Collapse the current session and forget the conversation id, and in the same tab
    /// Start over from `session/new`. At the beginning of the next normal transmission, write the main points of the current conversation ([`handoff_preamble`])
    /// Append only once. Leave a line break in the transcript (previous conversations can be read as is).
    /// When it cannot be used ([`Self::can_continue_in_new_session`]), do nothing (`false`).
    pub fn continue_in_new_session(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if !self.can_continue_in_new_session(index) {
            return false;
        }
        let Some(thread) = self.threads.get_mut(index) else {
            return false;
        };
        let Some(preamble) = handoff_preamble(&thread.entries, &thread.touched_files) else {
            return false;
        };
        // Do not report the end of the session you folded as "expired" (remove the serial number).
        thread.command_tx = None;
        thread.session_serial = 0;
        thread.acp_session_id = None;
        thread.session_used = false;
        thread.session_lost = false;
        thread.session_resumable = false;
        thread.auth_required = false;
        thread.replay_pending = false;
        thread.tokens_used = 0;
        thread.tokens_shown = 0.0;
        thread.plan.clear();
        thread.goal = None;
        thread.handoff_preamble = Some(preamble);
        thread.session_note = Some(SharedString::from(i18n::t!("agent.handoff_note")));
        thread
            .entries
            .push(Entry::Notice(SharedString::from(i18n::t!(
                "agent.handoff_divider"
            ))));
        let thread_id = thread.id.clone();
        self.prewarmed.remove(&thread_id);
        self.prewarm_order.retain(|id| *id != thread_id);
        // Also forget the DB conversation ID so that the previous conversation will not be `session/load` even after restarting.
        if let Some(storage) = self.storage.clone() {
            let forgotten = thread_id.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.clear_thread_session(&forgotten) {
                        eprintln!("Continue in new session: Unable to delete previous conversation id: {error:#}");
                    }
                })
                .detach();
        }
        self.persist_thread(index);
        // Start a new session without waiting for the send (the pill and token display align with the new conversation).
        // Silence if there is no agent (if sent, an error will occur in the same route).
        if let Some(cwd) = self.session_cwd(index) {
            if let Ok((command_tx, serial, usage_key)) = self.start_session(index, cwd, cx) {
                if let Some(thread) = self.threads.get_mut(index) {
                    thread.command_tx = Some(command_tx);
                    thread.session_serial = serial;
                    thread.usage_key = Some(usage_key);
                }
            }
        }
        if index == self.active {
            self.reset_transcript_list(true);
        }
        self.sync_running_registry(cx);
        cx.notify();
        true
    }

    /// Find the thread by id [`Self::continue_in_new_session`] (from the Chat list row menu).
    /// Chats closed with Chat will be opened first.
    pub fn continue_thread_in_new_session(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.thread_index_by_id(id).is_none() && self.chat_mode {
            self.open_chat(id, cx);
        }
        let Some(index) = self.thread_index_by_id(id) else {
            return false;
        };
        self.continue_in_new_session(index, cx)
    }

    /// Open the menu by right-clicking the tab (list row). **Does not change active tab**.
    pub(crate) fn open_thread_menu(
        &mut self,
        index: usize,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if index >= self.threads.len() {
            return;
        }
        self.open_menu = None;
        self.close_selector_menu_state(cx);
        self.link_menu = None;
        self.thread_menu = Some(ThreadMenu { index, position });
        cx.notify();
    }

    /// Close the menu. If it's open, `true`.
    pub(crate) fn close_thread_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.thread_menu.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// For development (offscreen validation): Open the thread's menu.
    #[cfg(debug_assertions)]
    pub fn debug_open_thread_menu(
        &mut self,
        index: usize,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_thread_menu(index, position, cx);
    }

    /// Thread right-click menu. The surface is the same as the selection pill menu (BG2, frame, corner 8, shadow), and the color is neutral.
    /// Draw at the location you pressed using the window coordinates (delay and draw to the front so that it is not cut by the panel frame).
    pub(crate) fn render_thread_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.thread_menu.as_ref()?;
        let index = menu.index;
        self.threads.get(index)?;
        let theme = self.theme.clone();
        let can_continue = self.can_continue_in_new_session(index);
        let item = |id: &'static str, label: String, enabled: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(if enabled { theme.fg1 } else { theme.fg2 })
                .when(enabled, |element| {
                    element
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                })
                .child(label)
        };
        let menu_box = div()
            .w(px(230.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            // Close when you press outside the menu (including another tab, transcript, or outside the panel).
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_thread_menu(cx);
            }))
            .child(
                item(
                    "thread-menu-rename",
                    i18n::t!("agent.thread_menu_rename"),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.thread_menu = None;
                        this.start_rename(index, window, cx);
                    }),
                ),
            )
            .child(
                item(
                    "thread-menu-continue",
                    i18n::t!("agent.thread_menu_continue"),
                    can_continue,
                )
                .tooltip(Tooltip::text(
                    i18n::t!("agent.thread_menu_continue_tip"),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        if !this.can_continue_in_new_session(index) {
                            return; // Lines that cannot be pressed (indicated by color) do not close the menu either
                        }
                        this.thread_menu = None;
                        this.continue_in_new_session(index, cx);
                    }),
                ),
            )
            .child(div().my(px(3.)).h(px(1.)).bg(theme.border))
            .child(
                item(
                    "thread-menu-close",
                    i18n::t!("agent.thread_menu_close"),
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.thread_menu = None;
                        this.remove_thread(index, cx);
                    }),
                ),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(menu.position)
                    .snap_to_window()
                    .child(menu_box),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// Add the played history ([`ReplayItem`]) to the transcript entry. If there is any amount discarded at the upper limit, put it at the top
/// Place a separator that says "Omit the previous N items." The subagent tool is the same as live, where the parent step comes first.
/// Fold under the parent only when it exists (if the parent is outside the upper limit, issue it as a normal procedure - O17). The correlation ID is left to connect the parent and child.
pub(crate) fn entries_from_replay(items: Vec<ReplayItem>, omitted: usize) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(items.len() + 1);
    if omitted > 0 {
        entries.push(Entry::Notice(SharedString::from(i18n::t!(
            "agent.history_omitted",
            "count" => omitted
        ))));
    }
    let mut steps: HashSet<String> = HashSet::new();
    for item in items {
        entries.push(match item {
            // Identify the mycoder news with a mark and return it to the card, but remove the introduction (`auto_prompt.rs`).
            ReplayItem::User(text) => match auto_prompt::replayed_user_entry(text) {
                Some(entry) => entry,
                None => continue,
            },
            ReplayItem::Agent(text) => Entry::Agent(SharedString::from(text)),
            ReplayItem::Tool(mut info) => {
                if info
                    .parent
                    .as_deref()
                    .is_some_and(|parent| !steps.contains(parent))
                {
                    info.parent = None;
                }
                if !info.id.is_empty() {
                    steps.insert(info.id.clone());
                }
                build_step_entry(info)
            }
        });
    }
    entries
}

/// Preface to "Continue in new session". **Do not summarize** — What people asked for (last 8)/Latest interactions
/// (6 people's utterances and agent's text) - Cut the files edited in this thread to length
/// Arrange. At the end, there is a heading ``This Request,'' followed by the person's new utterances. If there is no conversation, `None`.
pub(crate) fn handoff_preamble(entries: &[Entry], touched_files: &[PathBuf]) -> Option<String> {
    let requests: Vec<&SharedString> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::User(text) => Some(text),
            _ => None,
        })
        .collect();
    let mut recent: Vec<&Entry> = entries
        .iter()
        .rev()
        .filter(|entry| matches!(entry, Entry::User(_) | Entry::Agent(_)))
        .take(HANDOFF_RECENT_ENTRIES)
        .collect();
    recent.reverse();
    if requests.is_empty() && recent.is_empty() {
        return None;
    }
    let mut text = i18n::t!("agent.handoff_preamble_intro");
    text.push_str("\n\n");
    if !requests.is_empty() {
        text.push_str(&i18n::t!("agent.handoff_preamble_requests"));
        text.push('\n');
        let skip = requests.len().saturating_sub(HANDOFF_REQUESTS);
        for (number, request) in requests.iter().skip(skip).enumerate() {
            let request = clip_middle(request, HANDOFF_REQUEST_CHARS).replace('\n', "\n   ");
            text.push_str(&format!("{}. {request}\n", number + 1));
        }
        text.push('\n');
    }
    if !recent.is_empty() {
        text.push_str(&i18n::t!("agent.handoff_preamble_recent"));
        text.push('\n');
        for entry in recent {
            let (speaker, body) = match entry {
                Entry::User(body) => (i18n::t!("agent.handoff_preamble_you"), body),
                Entry::Agent(body) => (i18n::t!("agent.handoff_preamble_agent"), body),
                _ => continue,
            };
            text.push_str(&format!(
                "{speaker}\n{}\n\n",
                clip_middle(body, HANDOFF_RECENT_CHARS)
            ));
        }
    }
    if !touched_files.is_empty() {
        text.push_str(&i18n::t!("agent.handoff_preamble_files"));
        text.push('\n');
        for file in touched_files.iter().take(HANDOFF_FILES) {
            text.push_str(&format!("- {}\n", file.display()));
        }
        text.push('\n');
    }
    text.push_str(&i18n::t!("agent.handoff_preamble_request_now"));
    Some(text)
}

/// Cut a long sentence leaving only the beginning (2/3) and end (1/3). In the body of an agent's text, the conclusion tends to be at the end, and the person's request is
/// It's easy to remember the main point, so leave both ends.
fn clip_middle(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let head = max_chars * 2 / 3;
    let tail = max_chars - head;
    let head_text: String = text.chars().take(head).collect();
    let tail_text: String = text.chars().skip(count - tail).collect();
    format!("{head_text}\n…\n{tail_text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use acp_client::ToolCallInfo;

    fn plain(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::User(text) => format!("user:{text}"),
                Entry::Agent(text) => format!("agent:{text}"),
                Entry::Notice(text) => format!("notice:{text}"),
                Entry::Step {
                    tool,
                    result,
                    parent,
                    ..
                } => format!(
                    "step:{tool}:{}:{}",
                    parent.as_deref().unwrap_or("-"),
                    result.as_deref().unwrap_or("")
                ),
                other => format!("other:{}", entry_plain_text(other)),
            })
            .collect()
    }

    /// Replayed update (collapsed item) → transcript entry. If there is an omission, put a delimiter at the beginning.
    /// Subagent tools are folded under the parent only when the parent procedure exists first (same as live, O17).
    #[test]
    fn replayed_items_become_transcript_entries() {
        let tool = |id: &str, title: &str, parent: Option<&str>| {
            ReplayItem::Tool(ToolCallInfo {
                id: id.into(),
                title: Some(title.into()),
                kind: Some(acp_client::ToolCallKind::Read),
                locations: vec!["/repo/README.md".into()],
                diffs: Vec::new(),
                output: Some("# mycoder".into()),
                completed: Some(true),
                parent: parent.map(str::to_string),
            })
        };
        let items = vec![
            ReplayItem::User("README \u{3092}\u{76f4}\u{3057}\u{3066}".into()),
            ReplayItem::Agent("\u{8aad}\u{307f}\u{307e}\u{3059}\u{3002}".into()),
            tool("toolu_1", "Task \u{8abf}\u{3079}\u{308b}", None),
            tool("toolu_2", "Read README.md", Some("toolu_1")),
            tool("toolu_3", "Read orphan.rs", Some("gone")),
            ReplayItem::Agent("\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}".into()),
        ];
        let entries = entries_from_replay(items.clone(), 0);
        assert_eq!(
            plain(&entries),
            vec![
                "user:README \u{3092}\u{76f4}\u{3057}\u{3066}".to_string(),
                "agent:\u{8aad}\u{307f}\u{307e}\u{3059}\u{3002}".to_string(),
                "step:Task \u{8abf}\u{3079}\u{308b}:-:# mycoder".to_string(),
                "step:Read README.md:toolu_1:# mycoder".to_string(),
                "step:Read orphan.rs:-:# mycoder".to_string(),
                "agent:\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}".to_string(),
            ],
            "\u{89aa}\u{304c}\u{5c45}\u{308b}\u{30b5}\u{30d6}\u{30a8}\u{30fc}\u{30b8}\u{30a7}\u{30f3}\u{30c8}\u{306e}\u{624b}\u{9806}\u{306f}\u{89aa}\u{306b}\u{4ed8}\u{304d}\u{3001}\u{5c45}\u{306a}\u{3044}\u{7269}\u{306f}\u{666e}\u{901a}\u{306e}\u{624b}\u{9806}\u{306b}\u{306a}\u{308b}"
        );
        let entries = entries_from_replay(items, 34);
        assert_eq!(entries.len(), 7);
        match &entries[0] {
            Entry::Notice(text) => assert!(text.contains("34"), "{text}"),
            _ => panic!("The beginning is an abbreviation delimiter."),
        }
    }

    /// Preface to handover: What people asked for (oldest first, most recent 8), most recent interactions (6 most recent, delimiters and tools are
    /// Do not enter), edited file. If the text is long, cut it leaving both ends intact. If there is no conversation, I won't create it.
    #[test]
    fn handoff_preamble_quotes_requests_and_the_latest_exchange() {
        assert!(handoff_preamble(&[], &[]).is_none());
        assert!(
            handoff_preamble(&[Entry::Notice("\u{533a}\u{5207}\u{308a}".into())], &[]).is_none()
        );

        let mut entries = Vec::new();
        for number in 1..=10 {
            entries.push(Entry::User(format!("\u{4f9d}\u{983c}{number}").into()));
            entries.push(Entry::Step {
                id: None,
                tool: format!("Read file{number}.rs").into(),
                args: SharedString::default(),
                result: None,
                result_lines: 0,
                diffs: Vec::new(),
                parent: None,
            });
            entries.push(Entry::Agent(format!("\u{56de}\u{7b54}{number}").into()));
        }
        entries.push(Entry::Notice(
            "\u{533a}\u{5207}\u{308a}\u{306e}\u{77e5}\u{3089}\u{305b}".into(),
        ));
        let long_answer = format!("\u{7d50}\u{8ad6}\u{306e}\u{524d}\u{7f6e}\u{304d}{}\u{6700}\u{5f8c}\u{306e}\u{7d50}\u{8ad6}", "\u{3042}".repeat(3_000));
        entries.push(Entry::Agent(long_answer.into()));
        let touched = vec![PathBuf::from("/repo/src/rope.rs")];
        let preamble = handoff_preamble(&entries, &touched).expect("There's a conversation.");

        // People have requested only the last 8 things/oldest first.
        assert!(!preamble.contains("1. \u{4f9d}\u{983c}1\n"));
        assert!(!preamble.contains("\u{4f9d}\u{983c}2\n"));
        let third = preamble
            .find("1. \u{4f9d}\u{983c}3")
            .expect("From request 3");
        let tenth = preamble
            .find("8. \u{4f9d}\u{983c}10")
            .expect("Up to request 10");
        assert!(third < tenth);
        // 6 most recent interactions (text only for people/agents). Separators and tools are not included.
        let recent = &preamble[tenth..];
        assert!(recent.contains("\u{56de}\u{7b54}8"));
        assert!(!recent.contains("\u{56de}\u{7b54}7"));
        assert!(!preamble.contains("Read file"));
        assert!(!preamble.contains("\u{533a}\u{5207}\u{308a}\u{306e}\u{77e5}\u{3089}\u{305b}"));
        // Cut long texts leaving the head and tail intact.
        assert!(preamble.contains("\u{7d50}\u{8ad6}\u{306e}\u{524d}\u{7f6e}\u{304d}"));
        assert!(preamble.contains("\u{6700}\u{5f8c}\u{306e}\u{7d50}\u{8ad6}"));
        assert!(preamble.chars().count() < 8_000, "{}", preamble.len());
        assert!(preamble.contains("/repo/src/rope.rs"));
        // The last heading is "This Request" (followed by the person's new utterances).
        assert!(preamble
            .trim_end()
            .ends_with(i18n::t!("agent.handoff_preamble_request_now").trim_end()));
    }

    /// Create a panel with temporary settings (no pasting). The destination is not determined so as not to wake up the real agent.
    fn panel_with_temp_settings<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
    ) -> (Entity<AgentPanel>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_agent_history_{label}_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&root).expect("You can create a working directory");
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"onboarded":true,"agent_prewarm":false}"#)
            .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings), None, cx));
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        (panel, cx, root)
    }

    /// Play only once per thread, stacked before the transcript at the time it was opened. Sent while waiting for load
    /// Neither the utterance nor the live text that comes later is duplicated with the playback.
    #[gpui::test]
    fn a_replayed_conversation_lands_once_before_live_entries(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "replay");
        panel.update_in(cx, |panel, _window, cx| {
            let index = panel.threads.len();
            let mut thread = Thread::empty("CLI \u{306e}\u{4f1a}\u{8a71}", index);
            thread.acp_session_id = Some("cli-session".into());
            thread.replay_pending = true;
            // Utterances sent by a person while waiting for load (commands are processed after load).
            thread.entries.push(Entry::User(
                "\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}".into(),
            ));
            panel.threads.push(thread);
            panel.active = index;

            let replay = || AgentEvent::HistoryReplayed {
                items: vec![
                    ReplayItem::User("README \u{3092}\u{76f4}\u{3057}\u{3066}".into()),
                    ReplayItem::Agent("\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}".into()),
                ],
                omitted: 0,
            };
            panel.on_event(index, replay(), cx);
            panel.on_event(index, replay(), cx); // throw away second time
            panel.on_event(
                index,
                AgentEvent::SessionStarted {
                    session_id: "cli-session".into(),
                    resumed: true,
                    resumable: true,
                    steerable: false,
                },
                cx,
            );
            panel.on_event(index, AgentEvent::TurnStarted, cx);
            panel.on_event(
                index,
                AgentEvent::AgentChunk("\u{7d9a}\u{3051}\u{307e}\u{3059}\u{3002}".into()),
                cx,
            );
            let thread = &panel.threads[index];
            assert_eq!(
                plain(&thread.entries),
                vec![
                    "user:README \u{3092}\u{76f4}\u{3057}\u{3066}".to_string(),
                    "agent:\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}".to_string(),
                    "user:\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}".to_string(),
                    "agent:\u{7d9a}\u{3051}\u{307e}\u{3059}\u{3002}".to_string(),
                ]
            );
            assert!(!thread.replay_pending);
            assert_eq!(
                thread.last_prompt.as_deref(),
                Some("\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}")
            );
            // Discard plays that arrive in unsolicited threads.
            panel.on_event(index, replay(), cx);
            assert_eq!(panel.threads[index].entries.len(), 4);
        });
        std::fs::remove_dir_all(&root).expect("Cleaned up");
    }

    /// Open the agent's past conversation: The thread will be posted to the DB immediately, but the conversation ID will be written after the load is successful.
    /// Failed conversations do not become "mycoder conversations" (they remain in the agents' list of history and can be reopened).
    #[gpui::test]
    fn an_agent_session_becomes_known_only_after_it_loads(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "agent_session");
        let storage = storage::Storage::open(&root.join("mycoder.db")).expect("Open DB");
        let summary = |id: &str| {
            AgentSessionSummary {
            session_id: id.into(),
            cwd: root.clone(),
            title: Some("README \u{306e}\u{30a4}\u{30f3}\u{30b9}\u{30c8}\u{30fc}\u{30eb}\u{624b}\u{9806}\u{3092}\u{76f4}\u{3059}".into()),
            updated_at_ms: Some(1),
        }
        };
        panel.update_in(cx, |panel, _window, cx| {
            panel.storage = Some(storage.clone());
            panel.storage_scope = Some("scope".into());
            // Do not wake up since there is no destination (do not touch the real agent). Open just the thread.
            let failed = panel
                .open_agent_session("Claude Code", &summary("cli-failed"), cx)
                .expect("Open");
            assert_eq!(
                panel.threads[failed].name.as_ref(),
                "README \u{306e}\u{30a4}\u{30f3}\u{30b9}\u{30c8}\u{30fc}\u{30eb}\u{624b}\u{9806}\u{3092}\u{76f4}\u{3059}"
            );
            assert!(panel.threads[failed].replay_pending);
            assert_eq!(
                panel.open_agent_session("Claude Code", &summary("cli-failed"), cx),
                Some(failed),
                "\u{540c}\u{3058}\u{4f1a}\u{8a71}\u{306f}\u{958b}\u{304d}\u{76f4}\u{3055}\u{305a}\u{5207}\u{308a}\u{66ff}\u{3048}\u{308b}"
            );
            assert!(storage.load_known_sessions().expect("Readable").is_empty());
            // Load failed and a new session was created.
            panel.on_event(
                failed,
                AgentEvent::SessionStarted {
                    session_id: "fresh".into(),
                    resumed: false,
                    resumable: true,
                    steerable: false,
                },
                cx,
            );
            assert_eq!(
                storage.load_known_sessions().expect("Readable"),
                vec!["fresh".to_string()],
                "\u{958b}\u{3051}\u{306a}\u{304b}\u{3063}\u{305f}\u{4f1a}\u{8a71}\u{306f}\u{96a0}\u{3055}\u{306a}\u{3044}"
            );

            let loaded = panel
                .open_agent_session("Claude Code", &summary("cli-loaded"), cx)
                .expect("Open");
            panel.on_event(
                loaded,
                AgentEvent::HistoryReplayed {
                    items: vec![ReplayItem::User("README \u{3092}\u{76f4}\u{3057}\u{3066}".into())],
                    omitted: 0,
                },
                cx,
            );
            panel.on_event(
                loaded,
                AgentEvent::SessionStarted {
                    session_id: "cli-loaded".into(),
                    resumed: true,
                    resumable: true,
                    steerable: false,
                },
                cx,
            );
            let mut known = storage.load_known_sessions().expect("Readable");
            known.sort();
            assert_eq!(known, vec!["cli-loaded".to_string(), "fresh".to_string()]);
            let turns = storage
                .load_recent_turns(&panel.threads[loaded].id, 10)
                .expect("Readable");
            assert!(
                turns
                    .iter()
                    .any(|(role, content)| role == "user" && content == "README \u{3092}\u{76f4}\u{3057}\u{3066}"),
                "\u{518d}\u{751f}\u{3057}\u{305f}\u{4f1a}\u{8a71}\u{306f}\u{30b9}\u{30ec}\u{30c3}\u{30c9}\u{306e}\u{672c}\u{6587}\u{3068}\u{3057}\u{3066}\u{6b8b}\u{308b}: {turns:?}"
            );
        });
        std::fs::remove_dir_all(&root).expect("Cleaned up");
    }

    /// Continue in new session: discard conversation id and token, leave one line delimiter, only on next regular send
    /// Add a preface (displays as the person's text). Cannot be used while running.
    #[gpui::test]
    fn continuing_in_a_new_session_carries_the_preamble_once(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "handoff");
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.update_in(cx, |panel, _window, cx| {
            let index = panel.active;
            {
                let thread = &mut panel.threads[index];
                thread.entries = vec![
                    Entry::User("rope \u{306e}\u{30d0}\u{30b0}\u{3092}\u{76f4}\u{3057}\u{3066}".into()),
                    Entry::Agent("\u{5883}\u{754c}\u{3092}\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}".into()),
                ];
                thread.acp_session_id = Some("old-session".into());
                thread.tokens_used = 150_000;
            }
            assert!(panel.continue_in_new_session(index, cx));
            {
                let thread = &panel.threads[index];
                assert_eq!(thread.acp_session_id, None);
                assert_eq!(thread.tokens_used, 0);
                assert!(thread.handoff_preamble.is_some());
                assert!(matches!(thread.entries.last(), Some(Entry::Notice(_))));
                assert!(thread.session_note.is_some());
            }

            // Prepare the destination and transmission route and send (does not wake up the real agent).
            panel.dest_cwd = Some(root.clone());
            panel.threads[index].command_tx = Some(command_tx.clone());
            panel.send_prompt_text("\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}".into(), cx);
            assert!(
                panel.threads[index].handoff_preamble.is_none(),
                "1 \u{56de}\u{3067}\u{6368}\u{3066}\u{308b}"
            );
            assert!(matches!(
                panel.threads[index].entries.last(),
                Some(Entry::User(text)) if text.as_ref() == "\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}"
            ));
            assert!(
                !panel.continue_in_new_session(index, cx),
                "\u{5b9f}\u{884c}\u{4e2d}\u{306f}\u{4f7f}\u{3048}\u{306a}\u{3044}"
            );
            panel.threads[index].running = false;
            panel.send_prompt_text("\u{3082}\u{3046}\u{4e00}\u{3064}".into(), cx);
        });
        let first = match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(prompt)) => prompt,
            other => panic!("Expect prompt with prefix: {other:?}"),
        };
        assert!(first.starts_with(&i18n::t!("agent.handoff_preamble_intro")));
        assert!(first.contains("rope \u{306e}\u{30d0}\u{30b0}\u{3092}\u{76f4}\u{3057}\u{3066}"));
        assert!(first
            .contains("\u{5883}\u{754c}\u{3092}\u{76f4}\u{3057}\u{307e}\u{3057}\u{305f}\u{3002}"));
        assert!(first
            .trim_end()
            .ends_with("\u{7d9a}\u{304d}\u{3092}\u{304a}\u{9858}\u{3044}"));
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(prompt)) => {
                assert_eq!(prompt, "\u{3082}\u{3046}\u{4e00}\u{3064}")
            }
            other => panic!("Expect prompt without preamble: {other:?}"),
        }
        std::fs::remove_dir_all(&root).expect("Cleaned up");
    }

    /// Jump to full text search match: Load matches even outside the last 200 turns and show the utterance in the search bar.
    #[gpui::test]
    fn a_search_hit_beyond_the_restore_window_is_loaded_and_revealed(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "search_hit");
        let storage = storage::Storage::open(&root.join("mycoder.db")).expect("Open DB");
        storage
            .upsert_thread(
                "long",
                "\u{9577}\u{3044}\u{30b9}\u{30ec}\u{30c3}\u{30c9}",
                2,
                "scope",
                None,
                None,
                None,
                0,
                0,
            )
            .expect("I can write");
        storage
            .insert_turn(
                "long",
                "user",
                "\u{5883}\u{754c}\u{5024}\u{306e}\u{30d0}\u{30b0}\u{3092}\u{63a2}\u{3057}\u{3066}",
            )
            .expect("I can write");
        for number in 0..260 {
            storage
                .insert_turn("long", "agent", &format!("\u{4f5c}\u{696d} {number}"))
                .expect("I can write");
        }
        let hit = storage
            .search_thread_turns(None, true, "\u{5883}\u{754c}\u{5024}", 10)
            .expect("Searchable")
            .pop()
            .expect("There is a match");
        panel.update_in(cx, |panel, window, cx| {
            panel.storage = Some(storage.clone());
            let index = panel
                .open_thread_at_turn(&hit.thread_id, "\u{9577}\u{3044}\u{30b9}\u{30ec}\u{30c3}\u{30c9}", 2, 0, None, hit.turn_id, cx)
                .expect("Open");
            assert_eq!(panel.active, index);
            assert_eq!(
                panel.threads[index].entries.len(),
                261,
                "\u{4e00}\u{81f4}\u{3057}\u{305f}\u{767a}\u{8a71}\u{307e}\u{3067}\u{8aad}\u{307f}\u{8fbc}\u{3080}"
            );
            panel.reveal_transcript_match("\u{5883}\u{754c}\u{5024}", window, cx);
            let search = panel.transcript_search.as_ref().expect("Search bar opens");
            assert_eq!(search.entries, vec![0]);
            assert_eq!(search.current, 0);
        });
        std::fs::remove_dir_all(&root).expect("Cleaned up");
    }

    /// Conversations that mycoder requests from CLI for his own business can be identified by the beginning of the subject.
    #[gpui::test]
    fn helper_sessions_are_recognized_by_their_title_prefix(cx: &mut gpui::TestAppContext) {
        let prefixes = cx.update(|cx| helper_session_prefixes(cx));
        for key in ["agent.summary_prompt", "control.summary_prompt"] {
            let prompt = i18n::translate(key);
            assert!(prompt != key, "{key} is in en.toml");
            assert!(
                prefixes
                    .iter()
                    .any(|prefix| prompt.starts_with(prefix.as_str())),
                "{key}"
            );
        }
        for prompt in project::helper_prompts() {
            assert!(prefixes
                .iter()
                .any(|prefix| prompt.starts_with(prefix.as_str())));
        }
        assert!(
            !prefixes.iter().any(
                |prefix| "README \u{3092}\u{76f4}\u{3057}\u{3066}".starts_with(prefix.as_str())
            ),
            "\u{4eba}\u{306e}\u{4f1a}\u{8a71}\u{306f}\u{96a0}\u{3055}\u{306a}\u{3044}"
        );

        // A custom commit_message_prompt also opens helper conversations, so its prefix joins the list.
        let root = std::env::temp_dir().join(format!(
            "mycoder_history_commit_prompt_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("working directory");
        let settings_path = root.join("settings.json");
        let custom = "Write a KARASHI style commit note: title only, no body";
        std::fs::write(
            &settings_path,
            format!(r#"{{"commit_message_prompt":"{custom}"}}"#),
        )
        .expect("seed settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let prefixes = cx.update(|cx| helper_session_prefixes(cx));
        assert!(prefixes
            .iter()
            .any(|prefix| custom.starts_with(prefix.as_str())));
        std::fs::remove_dir_all(&root).expect("Cleaned up");
    }

    #[test]
    fn clip_middle_keeps_both_ends() {
        assert_eq!(clip_middle("  \u{77ed}\u{3044}  ", 10), "\u{77ed}\u{3044}");
        let clipped = clip_middle(&format!("\u{982d}{}\u{5c3b}", "x".repeat(100)), 30);
        assert!(clipped.starts_with("\u{982d}"));
        assert!(clipped.ends_with("\u{5c3b}"));
        assert!(clipped.contains("\n…\n"));
    }
}
