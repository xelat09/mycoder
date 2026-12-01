//! seat — a **seat** that uses only designated tools (FLEET §5.8; Fleet's Captain sits here).
//!
//! AgentPanel doesn't know about Fleet. A seat is a generic mechanism: "give this thread only these MCP tools, and answer permission prompts
//! according to mycoder's rules"; the caller supplies the contents (which tools, and the refusal wording).
//! Like Chat's adjudication (`chat.rs`), it **never asks a human** (as quiet as Bypass in practice).
//!
//! 1. **Session setup** — pin the permission mode to an "asking" mode, and pass only the seat's MCP tools
//! 2. **Permissions** — allow read, search, think, fetch, and the seat's tools; deny edit, delete, move, shell, and other tools
//! 3. **Watchdog** — when an edit/delete/move tool **completes** (it ran without asking permission = a rule violation),
//!    stop the turn and notify. Some agents let safe read-only shell commands through without asking,
//!    so shell isn't watched (too many false stops); dangerous shell use is refused via the permission prompt
//! 4. **Reassignment** — only one seat per name in the panel. Renaming removes the seat
//! 5. **Handoff** — discard the conversation and start a fresh session on the next send (the seat's owner keeps state in the ledger, so nothing is lost).
//!
//! Experiment (JOURNAL 2026-09-24): a Captain given only MCP tools directed everything with those tools all three times, and tried neither editing nor shell
//! The seat rules are a guardrail that does **not assume** that behavior (insurance for long conversations and other agents).

use super::*;
use acp_client::ToolCallKind;

/// Rules for a seat.
#[derive(Debug, Clone, PartialEq)]
pub struct SeatPolicy {
    /// Seat name (one seat per name in the panel; reassigning removes it from the previous thread).
    pub id: &'static str,
    /// MCP servers passed to this thread's session. These are passed **instead of** the user's configured MCP servers.
    pub mcp_servers: Vec<acp_client::mcp::McpServerConfig>,
    /// Names of allowed tools. Calls with an unknown kind (MCP tools) are allowed only when their title contains one of these names.
    pub allowed_tools: Vec<String>,
    /// Prefix of the one-line transcript notice when refusing (the tool title is appended).
    pub denied_notice: String,
    /// Prefix of the one-line transcript notice when a rule violation (an edit without permission) is detected.
    pub violation_notice: String,
}

/// One tool running in a seat thread (used by the watchdog and to match permission requests without a title).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SeatToolCall {
    kind: Option<ToolCallKind>,
    title: String,
}

/// The "asking" permission mode used by seats (the mode id advertised by the agent). `None` for agents that don't advertise one
/// = keep the agent's default (permission prompts still follow the seat rules, and the watchdog still works).
///
/// Claude Code's `default` asks before editing, shell, or MCP tools. Codex's `read-only` asks
/// before writing (codex-acp README: `read-only` / `agent` / `agent-full-access`).
pub fn seat_permission_mode(agent_label: &str) -> Option<&'static str> {
    match acp_client::AgentKind::by_label(agent_label)?.id {
        "claude" => Some("default"),
        "codex" => Some("read-only"),
        _ => None,
    }
}

/// Whether the title contains a seat tool name (both `mcp__mycoder__fleet_list_tasks` and `mcp.mycoder.fleet_list_tasks` spellings).
fn names_a_seat_tool(seat: &SeatPolicy, title: &str) -> bool {
    seat.allowed_tools
        .iter()
        .any(|tool| title.contains(tool.as_str()))
}

/// Adjudicate a permission request (pure function extracted for tests). `true` = allow.
/// `mcp_tool` = approval for an MCP tool (codex-acp sends it with kind "execute"). In that case, decide by title rather than kind.
fn seat_allows(seat: &SeatPolicy, kind: Option<ToolCallKind>, title: &str, mcp_tool: bool) -> bool {
    if mcp_tool {
        return names_a_seat_tool(seat, title);
    }
    match kind {
        Some(
            ToolCallKind::Read | ToolCallKind::Search | ToolCallKind::Think | ToolCallKind::Fetch,
        ) => true,
        Some(
            ToolCallKind::Edit | ToolCallKind::Delete | ToolCallKind::Move | ToolCallKind::Execute,
        ) => false,
        Some(ToolCallKind::Other) | None => names_a_seat_tool(seat, title),
    }
}

/// Things the watchdog watches (completion = rule violation).
fn is_writing_tool(kind: ToolCallKind) -> bool {
    matches!(
        kind,
        ToolCallKind::Edit | ToolCallKind::Delete | ToolCallKind::Move
    )
}

impl AgentPanel {
    /// Make a thread a seat. Remove the seat from any other thread with the same name (along with its preamble).
    /// Also align the displayed permission mode with the seat's mode (a pill still showing Bypass looks inconsistent with the rules).
    pub fn assign_seat(&mut self, index: usize, policy: SeatPolicy, cx: &mut Context<Self>) {
        if self
            .threads
            .get(index)
            .and_then(|thread| thread.seat.as_ref())
            .is_some_and(|seat| *seat == policy)
        {
            return;
        }
        let mut cleared = Vec::new();
        for (other, thread) in self.threads.iter_mut().enumerate() {
            if other != index
                && thread
                    .seat
                    .as_ref()
                    .is_some_and(|seat| seat.id == policy.id)
            {
                thread.seat = None;
                cleared.push(thread.id.clone());
            }
        }
        for id in cleared {
            self.prompt_context.remove(&id);
        }
        if let Some(thread) = self.threads.get_mut(index) {
            if let Some(mode) = seat_permission_mode(&thread.agent) {
                thread.permission_mode = SharedString::from(mode);
                thread.current_mode_id = SharedString::from(mode);
            }
            thread.seat = Some(policy);
        }
        cx.notify();
    }

    /// Remove the seat (return to a normal thread). Also remove the preamble. The session is rebuilt on the next send.
    pub fn clear_seat(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(index) else {
            return;
        };
        if thread.seat.take().is_none() {
            return;
        }
        let id = thread.id.clone();
        self.prompt_context.remove(&id);
        cx.notify();
    }

    /// The thread sitting in the seat of that name.
    pub fn seat_thread(&self, seat_id: &str) -> Option<usize> {
        self.threads
            .iter()
            .position(|thread| thread.seat.as_ref().is_some_and(|seat| seat.id == seat_id))
    }

    /// Prepare a thread by name without changing the visible tab (Captain's wake / notices don't steal the view).
    /// Create one if not found. Don't reuse an empty tab (don't take an empty tab the human opened).
    /// `aliases` are alternate names treated as the same thread (the previous-language name after switching display language).
    pub fn ensure_named_thread_quietly(
        &mut self,
        name: &str,
        aliases: &[String],
        agent: &str,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(index) = self.threads.iter().position(|thread| {
            thread.name.as_ref() == name
                || aliases.iter().any(|alias| alias == thread.name.as_ref())
        }) {
            return index;
        }
        let index = self.threads.len();
        let mut thread = Thread::empty(name.to_string(), index);
        apply_thread_defaults(&mut thread, cx);
        thread.agent = SharedString::from(agent.to_string());
        apply_agent_sticky(&mut thread, cx);
        thread.name_is_custom = true;
        self.threads.push(thread);
        cx.notify();
        index
    }

    /// Display name of the agent the thread talks to.
    pub fn thread_agent(&self, index: usize) -> Option<SharedString> {
        self.threads.get(index).map(|thread| thread.agent.clone())
    }

    /// Move a seat thread aside as a normal thread (rename it, remove the seat and preamble).
    /// Used when changing the Captain's agent: create a new seat while keeping the previous Captain's conversation.
    pub fn retire_seat_thread(&mut self, index: usize, name: String, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(index) else {
            return;
        };
        thread.name = SharedString::from(name);
        thread.name_is_custom = true;
        let unseated = thread.seat.take().is_some();
        let id = thread.id.clone();
        if unseated {
            self.prompt_context.remove(&id);
        }
        self.persist_thread(index);
        cx.notify();
    }

    /// Thread context size `(tokens used, limit)`. Used to decide when to hand off the conversation.
    pub fn thread_tokens(&self, index: usize) -> (u32, u32) {
        self.threads
            .get(index)
            .map(|thread| (thread.tokens_used, thread.tokens_max))
            .unwrap_or((0, 0))
    }

    /// Hand off the conversation (FLEET §5.6). Drop the command channel and conversation id; start with `session/new` on the next send.
    /// Leave a separator in the transcript (a one-line note that isn't a conversation and isn't sent to the agent). While running, awaiting approval, or
    /// awaiting an answer, do nothing (`false`).
    pub fn rotate_thread_session(
        &mut self,
        index: usize,
        divider: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self.threads.get_mut(index) else {
            return false;
        };
        if thread.running
            || thread.pending_permission.is_some()
            || thread.pending_elicitation.is_some()
        {
            return false;
        }
        thread.command_tx = None;
        // Don't report the end of a session we folded ourselves as "disconnected" (same as the idle valve).
        thread.session_serial = 0;
        thread.acp_session_id = None;
        thread.session_seated = false;
        thread.session_used = false;
        thread.session_note = None;
        thread.seat_tools.clear();
        thread.tokens_used = 0;
        thread
            .entries
            .push(Entry::Notice(SharedString::from(divider)));
        let thread_id = thread.id.clone();
        // Also forget the DB conversation id (so a restart doesn't `session/load` the old conversation).
        if let Some(storage) = self.storage.clone() {
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.clear_thread_session(&thread_id) {
                        eprintln!("Could not clear the old session id during handoff: {error:#}");
                    }
                })
                .detach();
        }
        self.sync_running_registry(cx);
        cx.notify();
        true
    }

    /// Override session setup with the seat rules (called from `start_session`).
    pub(crate) fn seat_session_preferences(
        &self,
        thread_index: usize,
        mut preferences: acp_client::SessionPreferences,
        cx: &App,
    ) -> acp_client::SessionPreferences {
        let Some(thread) = self.threads.get(thread_index) else {
            return preferences;
        };
        let Some(seat) = &thread.seat else {
            return preferences;
        };
        preferences.mode = seat_permission_mode(&thread.agent).map(str::to_string);
        // Don't let other MCP servers in (Codex also starts MCP servers from its own config; Claude brings in `~/.claude` config
        // and claude.ai connectors). Those differences are contained in acp_client.
        let agent_id = acp_client::AgentKind::by_label(&thread.agent)
            .map(|kind| kind.id)
            .unwrap_or_default();
        // If the Codex account was switched via settings (`agent_servers.codex.env.CODEX_HOME`), only stop the MCP servers from that
        // location (that's what codex-acp reads for the session, not mycoder's own `~/.codex`).
        let codex_home = crate::agent_server_override("codex", cx)
            .and_then(|codex| codex.env.get("CODEX_HOME").map(std::path::PathBuf::from));
        acp_client::preset::restrict_mcp_to(
            &mut preferences,
            agent_id,
            seat.mcp_servers.clone(),
            &acp_client::mcp::codex_configured_server_names_for(codex_home.as_deref()),
        );
        preferences
    }

    /// Adjudicate a permission request (`None` if not a seat thread = unchanged behavior). Answer with "allow **this time only**"
    /// (returning "always allow" makes the agent switch permission modes and stop asking).
    ///
    /// Requests without a title (codex-acp MCP approvals carry only an id and a flag) are judged by the title and kind of an earlier call with the same id.
    pub(crate) fn seat_permission(
        thread: &Thread,
        kind: Option<ToolCallKind>,
        title: &str,
        tool_call_id: &str,
        mcp_tool: bool,
    ) -> Option<chat::ChatPermission> {
        let seat = thread.seat.as_ref()?;
        let known = thread.seat_tools.get(tool_call_id);
        let title = match known {
            Some(call) if !call.title.is_empty() => format!("{title} {}", call.title),
            _ => title.to_string(),
        };
        let kind = kind.or_else(|| known.and_then(|call| call.kind));
        Some(if seat_allows(seat, kind, &title, mcp_tool) {
            chat::ChatPermission::Allow
        } else {
            chat::ChatPermission::Deny {
                notice: format!("{} {title}", seat.denied_notice),
            }
        })
    }

    /// Watchdog (tool start): record the kind and title of a tool that starts in a seat thread.
    pub(crate) fn seat_note_tool_started(thread: &mut Thread, info: &acp_client::ToolCallInfo) {
        if thread.seat.is_none() {
            return;
        }
        let call = thread.seat_tools.entry(info.id.clone()).or_default();
        if info.kind.is_some() {
            call.kind = info.kind;
        }
        if let Some(title) = info.title.as_ref().filter(|title| !title.is_empty()) {
            call.title = title.clone();
        }
    }

    /// Watchdog (tool update): if an edit/delete/move **succeeds**, that's a rule violation. Append a line to the transcript and
    /// return the tool title (the caller stops the turn and notifies the workspace).
    pub(crate) fn seat_check_tool_updated(
        thread: &mut Thread,
        info: &acp_client::ToolCallInfo,
    ) -> Option<String> {
        let seat = thread.seat.as_ref()?;
        let call = thread.seat_tools.entry(info.id.clone()).or_default();
        if info.kind.is_some() {
            call.kind = info.kind;
        }
        if let Some(title) = info.title.as_ref().filter(|title| !title.is_empty()) {
            call.title = title.clone();
        }
        if info.completed.is_none() {
            return None;
        }
        let kind = thread.seat_tools.remove(&info.id)?.kind?;
        if info.completed != Some(true) || !is_writing_tool(kind) {
            return None;
        }
        let title = info.title.clone().unwrap_or_else(|| format!("{kind:?}"));
        let notice = format!("{} {title}", seat.violation_notice);
        thread
            .entries
            .push(Entry::Agent(SharedString::from(notice)));
        Some(title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captain_seat() -> SeatPolicy {
        SeatPolicy {
            id: "captain",
            mcp_servers: Vec::new(),
            allowed_tools: vec!["fleet_propose_tasks".into(), "fleet_list_tasks".into()],
            denied_notice: "Denied:".into(),
            violation_notice: "Violation:".into(),
        }
    }

    #[test]
    fn a_seat_allows_reading_and_its_own_tools_and_refuses_writing_and_the_shell() {
        let seat = captain_seat();
        assert!(seat_allows(
            &seat,
            Some(ToolCallKind::Read),
            "Read src/main.rs",
            false
        ));
        assert!(seat_allows(
            &seat,
            Some(ToolCallKind::Search),
            "Grep TODO",
            false
        ));
        assert!(seat_allows(
            &seat,
            Some(ToolCallKind::Fetch),
            "WebFetch",
            false
        ));
        assert!(seat_allows(
            &seat,
            Some(ToolCallKind::Other),
            "mcp__mycoder__fleet_propose_tasks",
            false
        ));
        assert!(
            seat_allows(&seat, None, "mycoder.fleet_list_tasks", false),
            "also catch per-agent spelling differences by name"
        );
        assert!(!seat_allows(
            &seat,
            Some(ToolCallKind::Edit),
            "Edit src/main.rs",
            false
        ));
        assert!(!seat_allows(&seat, Some(ToolCallKind::Delete), "rm", false));
        assert!(!seat_allows(&seat, Some(ToolCallKind::Move), "mv", false));
        assert!(
            !seat_allows(
                &seat,
                Some(ToolCallKind::Execute),
                "mycoder fleet create . x",
                false
            ),
            "reject shell even if it includes a tool name (CLI loophole)"
        );
        assert!(!seat_allows(
            &seat,
            Some(ToolCallKind::Other),
            "mcp__higgsfield__generate_image",
            false
        ));
        assert!(!seat_allows(&seat, None, "write_file", false));
        // codex-acp MCP approvals arrive with kind "execute". With the flag, decide by title (to distinguish from shell).
        assert!(seat_allows(
            &seat,
            Some(ToolCallKind::Execute),
            "mcp.mycoder.fleet_propose_tasks",
            true
        ));
        assert!(!seat_allows(
            &seat,
            Some(ToolCallKind::Execute),
            "mcp.computer-use.click",
            true
        ));
        assert!(
            !seat_allows(
                &seat,
                Some(ToolCallKind::Execute),
                "fleet_list_tasks",
                false
            ),
            "reject an execute without the flag as shell"
        );
    }

    #[test]
    fn seat_modes_are_the_asking_modes_of_each_agent() {
        assert_eq!(seat_permission_mode("Claude Code"), Some("default"));
        assert_eq!(seat_permission_mode("Codex"), Some("read-only"));
        assert_eq!(seat_permission_mode("Qwen Code"), None);
        assert_eq!(seat_permission_mode("unknown"), None);
    }
}
