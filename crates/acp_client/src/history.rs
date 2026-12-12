//! history — agent-side conversation history (O15). `session/list` lists past conversations and `session/load`
//! folds the replayed history into transcript items.
//!
//! - **Listing** ([`list_sessions_on`]): only when the history view is opened, start **one agent just for the listing**,
//!   call only `initialize` → `session/list` and fold. No `session/new` (do not create a conversation) and no prompt
//!   sent (no charges). Do not call it unless the agent advertises `sessionCapabilities.list`.
//!   - claude-agent-acp 0.81.1: returns the SDK's `listSessions({dir})` result in one shot (no nextCursor).
//!     **Conversations created with the CLI (`claude`) show up too**, including other worktrees of the same repo (SDK default).
//!     Conversations without a cwd are dropped by the adapter (`dist/acp-agent.js` 1201-1217).
//!   - codex-acp 1.13.1: returns the `codex app-server` thread list (including `cli` in sourceKinds) a page at a time.
//!     cwd filtering applies **only within a page**, so keep reading even empty pages while there is a nextCursor.
//!     （`dist/index.js` 34207-34250）。
//! - **Replay** ([`ReplayLog`]): fold `session/update` updates arriving during `session/load` into "human utterances,
//!   agent body text, tool calls". Discard thinking, plans and usage. Also discard subagent **utterances** (Claude's
//!   `_meta.claudeCode.parentToolUseId`, Codex's `_meta.codex.subagent`) to read only the main conversation.
//!   Keep subagent **tools** with the parent correlation id as in live use (the UI folds them under the parent, O17).
//!   Replay delivers **body text block by block** (Claude per message content block, Codex per thread item), so
//!   consecutive blocks of the same utterance are joined as paragraphs.

use crate::{
    initialize_request, map_tool_kind, subagent_parent, tool_completed, tool_diffs, tool_locations,
    tool_output, with_handshake_timeout, with_timeout, AgentCommand, ToolCallInfo,
};
use acp::v1::schema as v1;
use agent_client_protocol as acp;
use anyhow::{Context as _, Result};
use host::{CommandSpec, Host};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Number of items to keep from a replay (cap on transcript items). Older ones are dropped and only their count is kept
/// (matching the latest 200 turns restored from the DB).
pub const REPLAY_KEEP: usize = 200;

/// Max pages to read in one listing. codex-acp filters cwd only within a page, so cap the loop even if empty pages
/// keep coming.
const MAX_LIST_PAGES: usize = 20;

/// Timeout for one `session/list` call.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);

/// One past conversation on the agent side (`session/list`'s `SessionInfo` mapped to a UI-independent form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionSummary {
    /// Agent-side conversation key (passed to `session/load`; Claude Code uses the conversation UUID).
    pub session_id: String,
    /// Where the conversation started (absolute path). May be another worktree of the same repository.
    pub cwd: PathBuf,
    /// Conversation title (assigned by the agent; may be absent).
    pub title: Option<String>,
    /// Last activity time (unix ms). `None` if the agent does not report it or it cannot be read.
    pub updated_at_ms: Option<i64>,
}

/// Result of [`list_sessions_on`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionListing {
    /// Listing (in the order the agent returned).
    Listed(Vec<AgentSessionSummary>),
    /// The agent does not advertise `session/list` (cannot produce a listing).
    Unsupported,
}

/// For the history view: start an agent on `host` and list past conversations for `cwd` (stop after reading at most
/// `limit` entries). **No prompt is sent and no `session/new` is created.** The process is folded away when done.
/// For a remote (SSH) project the agent runs remotely, so remote conversations are listed.
pub async fn list_sessions_on(
    host: Arc<dyn Host>,
    command: AgentCommand,
    cwd: PathBuf,
    limit: usize,
) -> Result<SessionListing> {
    let spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        .envs(host::task_environment(host.as_ref(), &command.cwd)?)
        .envs(command.env.clone());
    let mut process = host
        .spawn_process(&spec)
        .with_context(|| format!("cannot start ACP agent: {}", command.path.display()))?;
    let stdin = process.take_stdin()?;
    let stdout = process.take_stdout()?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );
    let outcome = acp::Client
        .v1()
        .connect_with(transport, async move |connection| {
            let initialized = with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            if initialized
                .agent_capabilities
                .session_capabilities
                .list
                .is_none()
            {
                return Ok(SessionListing::Unsupported);
            }
            let mut sessions = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..MAX_LIST_PAGES {
                let request = v1::ListSessionsRequest::new()
                    .cwd(cwd.clone())
                    .cursor(cursor.clone());
                let response = with_timeout(
                    LIST_TIMEOUT,
                    "ACP session/list",
                    connection.send_request(request).block_task(),
                )
                .await?;
                sessions.extend(summaries_from(response.sessions));
                cursor = response.next_cursor.filter(|next| !next.is_empty());
                if cursor.is_none() || sessions.len() >= limit {
                    break;
                }
            }
            Ok::<_, acp::Error>(SessionListing::Listed(sessions))
        })
        .await
        .context("ACP session/list failed");
    drop(process);
    outcome
}

/// Map a `session/list` response into [`AgentSessionSummary`]. Trim titles and treat empty ones as absent.
pub fn summaries_from(sessions: Vec<v1::SessionInfo>) -> Vec<AgentSessionSummary> {
    sessions
        .into_iter()
        .map(|info| AgentSessionSummary {
            session_id: info.session_id.to_string(),
            cwd: info.cwd,
            title: info
                .title
                .map(|title| title.trim().to_string())
                .filter(|title| !title.is_empty()),
            updated_at_ms: info.updated_at.as_deref().and_then(parse_iso8601_ms),
        })
        .collect()
}

/// "Agent's past conversations" for the history view: conversations mycoder already has (ids in `known`),
/// conversations whose title starts with any `hidden_title_prefixes` (summaries or names mycoder asked the CLI for),
/// deduplicated and sorted newest first (undated ones last), up to `limit` entries.
pub fn fresh_sessions(
    listed: Vec<AgentSessionSummary>,
    known: &HashSet<String>,
    hidden_title_prefixes: &[String],
    limit: usize,
) -> Vec<AgentSessionSummary> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut sessions: Vec<AgentSessionSummary> = listed
        .into_iter()
        .filter(|session| !known.contains(&session.session_id))
        .filter(|session| {
            !session.title.as_deref().is_some_and(|title| {
                let title = title.trim_start();
                hidden_title_prefixes
                    .iter()
                    .any(|prefix| !prefix.is_empty() && title.starts_with(prefix.as_str()))
            })
        })
        .filter(|session| seen.insert(session.session_id.clone()))
        .collect();
    // `Option` has None < Some, so descending order puts undated entries at the end.
    sessions.sort_by_key(|left| std::cmp::Reverse(left.updated_at_ms));
    sessions.truncate(limit);
    sessions
}

/// An ISO 8601 timestamp (`2026-09-26T01:02:03.456Z`, with `+09:00`, or no offset = UTC) to unix ms.
/// Returns `None` if unreadable. ACP `updatedAt` is usually in JavaScript `toISOString()` form.
pub fn parse_iso8601_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once(['T', 't', ' '])?;
    let mut date_parts = date.splitn(3, '-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    let (time, offset_seconds) = match rest.strip_suffix(['Z', 'z']) {
        Some(time) => (time, 0),
        None => match rest.rfind(['+', '-']) {
            Some(index) => {
                let (time, zone) = rest.split_at(index);
                let sign = if zone.starts_with('-') { -1 } else { 1 };
                let zone = &zone[1..];
                if !zone.is_ascii() {
                    return None;
                }
                let (hours, minutes) = zone
                    .split_once(':')
                    .unwrap_or_else(|| zone.split_at(zone.len().min(2)));
                let hours: i64 = hours.parse().ok()?;
                let minutes: i64 = if minutes.is_empty() {
                    0
                } else {
                    minutes.parse().ok()?
                };
                (time, sign * (hours * 3600 + minutes * 60))
            }
            None => (rest, 0),
        },
    };
    let mut time_parts = time.splitn(3, ':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let (second, fraction) = match time_parts.next() {
        Some(seconds) => match seconds.split_once(['.', ',']) {
            Some((whole, fraction)) => (whole.parse::<i64>().ok()?, fraction),
            None => (seconds.parse::<i64>().ok()?, ""),
        },
        None => (0, ""),
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
        || !fraction.chars().all(|character| character.is_ascii_digit())
    {
        return None;
    }
    // Fractional part only to millisecond precision (pad with zeros if shorter).
    let millis = fraction
        .chars()
        .chain(std::iter::repeat('0'))
        .take(3)
        .collect::<String>()
        .parse::<i64>()
        .ok()?;
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1_000 + millis)
}

/// Calendar date → days since 1970-01-01 (proleptic Gregorian, Howard Hinnant's days_from_civil algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// One item of replayed history (UI-independent).
#[derive(Debug, Clone)]
pub enum ReplayItem {
    /// A human utterance.
    User(String),
    /// Agent body text.
    Agent(String),
    /// A tool call (start folded with later updates).
    Tool(ToolCallInfo),
}

/// Role of an utterance being extended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaker {
    User,
    Agent,
}

/// Fold a `session/load` replay into a sequence of [`ReplayItem`]s. Once over the `keep` cap, drop the oldest and
/// count the drops (the transcript shows only "N earlier items omitted").
#[derive(Debug)]
pub struct ReplayLog {
    items: VecDeque<ReplayItem>,
    omitted: usize,
    keep: usize,
    /// The utterance currently being extended (role and message id). A change of role or id starts a new item.
    open_text: Option<(Speaker, Option<String>)>,
}

impl ReplayLog {
    pub fn new(keep: usize) -> ReplayLog {
        ReplayLog {
            items: VecDeque::new(),
            omitted: 0,
            keep: keep.max(1),
            open_text: None,
        }
    }

    /// Take in one replayed `session/update`.
    pub fn push(&mut self, update: v1::SessionUpdate) {
        match update {
            v1::SessionUpdate::UserMessageChunk(chunk) => self.push_text(Speaker::User, chunk),
            v1::SessionUpdate::AgentMessageChunk(chunk) => self.push_text(Speaker::Agent, chunk),
            v1::SessionUpdate::ToolCall(tool_call) => {
                // Keep subagent tools too (with the parent correlation id; the UI folds them under the parent, as in live use).
                self.open_text = None;
                self.push_item(ReplayItem::Tool(ToolCallInfo {
                    id: tool_call.tool_call_id.0.to_string(),
                    title: Some(tool_call.title),
                    kind: Some(map_tool_kind(tool_call.kind)),
                    locations: tool_locations(&tool_call.locations),
                    diffs: tool_diffs(&tool_call.content),
                    output: tool_output(&tool_call.content),
                    completed: tool_completed(tool_call.status),
                    parent: subagent_parent(tool_call.meta.as_ref()),
                }));
            }
            v1::SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.0.to_string();
                let Some(info) = self.items.iter_mut().rev().find_map(|item| match item {
                    ReplayItem::Tool(info) if info.id == id => Some(info),
                    _ => None,
                }) else {
                    return; // no start in the replay (dropped at the cap or belongs to a subagent)
                };
                if info.parent.is_none() {
                    info.parent = subagent_parent(update.meta.as_ref());
                }
                let fields = update.fields;
                if let Some(title) = fields.title.filter(|title| !title.is_empty()) {
                    info.title = Some(title);
                }
                if let Some(kind) = fields.kind {
                    info.kind = Some(map_tool_kind(kind));
                }
                if let Some(locations) = fields.locations.as_deref() {
                    let locations = tool_locations(locations);
                    if !locations.is_empty() {
                        info.locations = locations;
                    }
                }
                if let Some(content) = fields.content.as_deref() {
                    let diffs = tool_diffs(content);
                    if !diffs.is_empty() {
                        info.diffs = diffs;
                    }
                    if let Some(output) = tool_output(content) {
                        info.output = Some(output);
                    }
                }
                if let Some(completed) = fields.status.and_then(tool_completed) {
                    info.completed = Some(completed);
                }
            }
            // Thinking, plans, usage and status are not transcript body text (status flows on a separate path).
            _ => {}
        }
    }

    /// Folded items (oldest first) and the number of items dropped at the cap.
    pub fn finish(self) -> (Vec<ReplayItem>, usize) {
        (self.items.into_iter().collect(), self.omitted)
    }

    fn push_text(&mut self, speaker: Speaker, chunk: v1::ContentChunk) {
        if is_subagent(chunk.meta.as_ref()) {
            return;
        }
        // Images and resources are not good reading material, so drop them (keep only body text).
        let v1::ContentBlock::Text(text) = chunk.content else {
            return;
        };
        let message_id = chunk.message_id.map(|id| id.to_string());
        let continues = match &self.open_text {
            Some((open_speaker, open_id)) => {
                *open_speaker == speaker
                    && (open_id.is_none() || message_id.is_none() || *open_id == message_id)
            }
            None => false,
        };
        if continues {
            if let Some(ReplayItem::User(existing) | ReplayItem::Agent(existing)) =
                self.items.back_mut()
            {
                // Next block of the same utterance = join as a paragraph (blocks arrive one by one).
                if !existing.is_empty() && !existing.ends_with('\n') && !text.text.starts_with('\n')
                {
                    existing.push_str("\n\n");
                }
                existing.push_str(&text.text);
                if message_id.is_some() {
                    self.open_text = Some((speaker, message_id));
                }
                return;
            }
        }
        if text.text.trim().is_empty() {
            return;
        }
        self.open_text = Some((speaker, message_id));
        self.push_item(match speaker {
            Speaker::User => ReplayItem::User(text.text),
            Speaker::Agent => ReplayItem::Agent(text.text),
        });
    }

    fn push_item(&mut self, item: ReplayItem) {
        self.items.push_back(item);
        while self.items.len() > self.keep {
            self.items.pop_front();
            self.omitted += 1;
        }
    }
}

/// Whether this is a subagent utterance (not shown in the main conversation's transcript).
fn is_subagent(meta: Option<&v1::Meta>) -> bool {
    let Some(meta) = meta else {
        return false;
    };
    let claude = meta
        .get("claudeCode")
        .and_then(|claude| claude.get("parentToolUseId"))
        .is_some_and(serde_json::Value::is_string);
    let codex = meta
        .get("codex")
        .and_then(|codex| codex.get("subagent"))
        .is_some_and(|subagent| !subagent.is_null());
    claude || codex
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn update(value: serde_json::Value) -> v1::SessionUpdate {
        serde_json::from_value(value).expect("readable as SessionUpdate")
    }

    fn text_chunk(kind: &str, text: &str, message_id: Option<&str>) -> v1::SessionUpdate {
        let mut value = json!({
            "sessionUpdate": kind,
            "content": {"type": "text", "text": text},
        });
        if let Some(message_id) = message_id {
            value["messageId"] = json!(message_id);
        }
        update(value)
    }

    fn describe(items: &[ReplayItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                ReplayItem::User(text) => format!("user:{text}"),
                ReplayItem::Agent(text) => format!("agent:{text}"),
                ReplayItem::Tool(info) => format!(
                    "tool:{}:{}:{}:{:?}:{}",
                    info.title.as_deref().unwrap_or(""),
                    info.locations.join(","),
                    info.output.as_deref().unwrap_or(""),
                    info.completed,
                    info.parent.as_deref().unwrap_or("-")
                ),
            })
            .collect()
    }

    /// Replayed update → transcript item: split utterances by role and message id and join blocks of the same
    /// utterance with paragraphs. Fold later updates into tool starts. Discard thinking and subagent internals.
    #[test]
    fn replayed_updates_fold_into_turns_and_tool_calls() {
        let mut log = ReplayLog::new(REPLAY_KEEP);
        log.push(text_chunk(
            "user_message_chunk",
            "fix the rope bug",
            Some("u1"),
        ));
        log.push(text_chunk("agent_thought_chunk", "thinking", Some("a1")));
        log.push(text_chunk(
            "agent_message_chunk",
            "I'll take a look.",
            Some("a1"),
        ));
        log.push(text_chunk(
            "agent_message_chunk",
            "The cause is the boundary.",
            Some("a1"),
        ));
        log.push(update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Read rope.rs",
            "kind": "read",
            "status": "pending",
            "locations": [{"path": "/repo/rope.rs"}],
        })));
        // Subagent utterance (claude): not shown in the main transcript. Tools are kept with a parent id.
        log.push(update(json!({
            "sessionUpdate": "user_message_chunk",
            "content": {"type": "text", "text": "instruction to the subagent"},
            "_meta": {"claudeCode": {"parentToolUseId": "t1"}},
        })));
        log.push(update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t2",
            "title": "Grep split",
            "kind": "search",
            "status": "completed",
            "_meta": {"claudeCode": {"parentToolUseId": "t1"}},
        })));
        log.push(update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "fn split()"}}],
        })));
        log.push(text_chunk("agent_message_chunk", "Fixed it.", Some("a2")));
        // An agent continuation with no id (same role) joins the same utterance.
        log.push(text_chunk(
            "agent_message_chunk",
            "The tests pass too.",
            None,
        ));
        log.push(text_chunk("user_message_chunk", "thanks", Some("u2")));
        let (items, omitted) = log.finish();
        assert_eq!(omitted, 0);
        assert_eq!(
            describe(&items),
            vec![
                "user:fix the rope bug".to_string(),
                "agent:I'll take a look.\n\nThe cause is the boundary.".to_string(),
                "tool:Read rope.rs:/repo/rope.rs:fn split():Some(true):-".to_string(),
                "tool:Grep split:::Some(true):t1".to_string(),
                "agent:Fixed it.\n\nThe tests pass too.".to_string(),
                "user:thanks".to_string(),
            ]
        );
    }

    /// Even with the same role, a different message id starts a new utterance (user sent twice in a row, or resent after an interrupt).
    #[test]
    fn a_new_message_id_starts_a_new_turn() {
        let mut log = ReplayLog::new(REPLAY_KEEP);
        log.push(text_chunk("user_message_chunk", "first time", Some("u1")));
        log.push(text_chunk("user_message_chunk", "second time", Some("u2")));
        log.push(update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "codex child"},
            "_meta": {"codex": {"subagent": {"threadId": "child"}}},
        })));
        let (items, _) = log.finish();
        assert_eq!(
            describe(&items),
            vec![
                "user:first time".to_string(),
                "user:second time".to_string()
            ]
        );
    }

    /// Drop the oldest items over the cap and count them. Updates to dropped tools are silently discarded.
    #[test]
    fn replay_keeps_the_latest_items_and_counts_the_rest() {
        let mut log = ReplayLog::new(2);
        log.push(update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "old",
            "title": "Read a.rs",
            "kind": "read",
            "status": "pending",
        })));
        log.push(text_chunk("user_message_chunk", "next", Some("u1")));
        log.push(text_chunk("agent_message_chunk", "yes", Some("a1")));
        log.push(update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "old",
            "status": "completed",
        })));
        let (items, omitted) = log.finish();
        assert_eq!(omitted, 1);
        assert_eq!(
            describe(&items),
            vec!["user:next".to_string(), "agent:yes".to_string()]
        );
    }

    /// A `session/list` response → history rows: conversations mycoder already has, conversations it asked the CLI for
    /// (recognized by a title prefix), deduplicated and newest first, up to the cap.
    #[test]
    fn listed_sessions_drop_known_ones_and_sort_newest_first() {
        let response: v1::ListSessionsResponse = serde_json::from_value(json!({
            "sessions": [
                {"sessionId": "old", "cwd": "/repo", "title": "old conversation",
                 "updatedAt": "2026-09-01T00:00:00.000Z"},
                {"sessionId": "known", "cwd": "/repo", "title": "mycoder thread",
                 "updatedAt": "2026-09-25T00:00:00.000Z"},
                {"sessionId": "new", "cwd": "/repo-wt", "title": "  CLI conversation  ",
                 "updatedAt": "2026-09-20T12:00:00Z"},
                {"sessionId": "untimed", "cwd": "/repo", "title": "   "},
                {"sessionId": "new", "cwd": "/repo", "title": "duplicate"},
                {"sessionId": "helper", "cwd": "/repo",
                 "title": "The input is the instructions and results of the agent turn. What to do…",
                 "updatedAt": "2026-09-26T00:00:00.000Z"},
            ],
        }))
        .expect("readable as a response");
        let listed = summaries_from(response.sessions);
        let known: HashSet<String> = ["known".to_string()].into_iter().collect();
        let hidden = vec![
            "The input is the instructions and results of the".to_string(),
            String::new(),
        ];
        let rows = fresh_sessions(listed.clone(), &known, &hidden, 10);
        let ids: Vec<&str> = rows.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, vec!["new", "old", "untimed"]);
        assert_eq!(rows[0].title.as_deref(), Some("CLI conversation"));
        assert_eq!(rows[0].cwd, PathBuf::from("/repo-wt"));
        assert_eq!(rows[2].title, None, "blank-only title is absent");
        assert_eq!(rows[2].updated_at_ms, None);
        assert_eq!(
            fresh_sessions(listed, &known, &hidden, 1).len(),
            1,
            "limit takes effect"
        );
    }

    #[test]
    fn iso_timestamps_become_unix_milliseconds() {
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso8601_ms("2026-09-26T01:02:03.456Z"),
            Some(1_790_384_523_456)
        );
        // With an offset: 10:02:03 at +09:00 is 01:02:03 UTC.
        assert_eq!(
            parse_iso8601_ms("2026-09-26T10:02:03+09:00"),
            Some(1_790_384_523_000)
        );
        assert_eq!(
            parse_iso8601_ms("2026-09-25T20:02:03.5-05:00"),
            Some(1_790_384_523_500)
        );
        // End of February in a leap year.
        assert_eq!(
            parse_iso8601_ms("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(parse_iso8601_ms("yesterday"), None);
        assert_eq!(parse_iso8601_ms("2026-13-01T00:00:00Z"), None);
    }
}
