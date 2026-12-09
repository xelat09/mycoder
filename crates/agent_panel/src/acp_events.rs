use super::*;

impl AgentPanel {
    /// Apply [`AgentEvent`]s from `run_session` to the transcript incrementally (the heart of streaming).
    /// Append incremental text to the previous entry of the same kind (a new turn starts with a User entry, so it splits naturally).
    pub(crate) fn on_event(
        &mut self,
        thread_index: usize,
        event: AgentEvent,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let panel_visibly_active = self.is_visibly_active();
        // Under reduce motion, do not restart reveal but reveal everything immediately (do not reset to 0 and flash empty).
        let animate_visible_stream =
            thread_index == active && panel_visibly_active && !cx.reduce_motion();
        let mut start_token_ticker = false;
        let mut celebrate_now = false;
        let mut logged_in = false;
        // Advertisements (models/thinking/modes) are agent-specific, so record them in stock for use in other tabs.
        // While `thread` is borrowed we cannot touch self, so apply everything together at the end.
        // The stock key is the launch-time key ([`Thread::stock_key`]; otherwise derive the current settings key at the end).
        let mut stocked_configs: Option<(Option<StockKey>, Vec<ConfigOption>)> = None;
        let mut stocked_modes: Option<(Option<StockKey>, Vec<(SharedString, SharedString)>)> = None;
        let mut stocked_commands: Option<(SharedString, Vec<acp_client::SlashCommand>)> = None;
        // Rate-limit notice (O11). Accumulate into the per-key global store at the end. The key is the thread's
        // "launch-time key" (R08). `None` = no session launched (determine from current destination and settings).
        let mut rate_limits: Option<(Option<usage::UsageKey>, acp_client::usage::RateLimits)> =
            None;
        // The agent that sent a conversation title (recorded in stock as "self-names") and the name it set.
        let mut titled_by_agent: Option<SharedString> = None;
        let mut agent_renamed: Option<SharedString> = None;
        let mut ensure_reveal = false; // active is streaming Agent/Thinking → typewriter running
        let mut reveal_reset = false; // a new stream entry started → type from the beginning
        let mut stream_updated = false;
        // Handle a transport disconnect on a separate path before borrowing the thread (discard send channel, fold turn,
        // raise banner). After this, the event channel closes and `session_ended` also runs, but it
        // only cleans up when the serial identifies the same session.
        if matches!(event, AgentEvent::SessionLost) {
            self.on_session_lost(thread_index, cx);
            return;
        }
        // A steering result touches the queue, interrupts, and flushes, so handle it outside the thread borrow.
        if let AgentEvent::Steered { id, outcome } = event {
            self.on_steered(thread_index, id, outcome, cx);
            return;
        }
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        let turn_finished = matches!(
            event,
            AgentEvent::TurnEnded { .. } | AgentEvent::Failed(_) | AgentEvent::AuthRequired { .. }
        );
        let turn_started = matches!(event, AgentEvent::TurnStarted);
        // Completion sound and celebration are **only for normal completion** (no celebration for interruption/rejection/failure).
        let turn_succeeded = matches!(
            event,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed
            }
        );
        // How the turn ended (OS notification wording, O12). Meaningful only when `turn_finished`.
        let turn_outcome = match &event {
            AgentEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
            } => TurnOutcome::Interrupted,
            AgentEvent::Failed(_) => TurnOutcome::Failed,
            _ => TurnOutcome::Completed,
        };
        let mut permission_waiting = matches!(event, AgentEvent::PermissionRequest { .. });
        let elicitation_waiting = matches!(event, AgentEvent::ElicitationRequest { .. });
        let mut files_touched: Option<(Vec<std::path::PathBuf>, Hsla)> = None;
        let mut session_id_changed = false;
        let resumed_session = matches!(event, AgentEvent::SessionStarted { resumed: true, .. });
        let session_started = matches!(event, AgentEvent::SessionStarted { .. });
        let mut history_replayed = false;
        let mut seat_violation: Option<(SharedString, String)> = None;
        match event {
            AgentEvent::SessionStarted {
                session_id,
                resumed,
                resumable,
                steerable,
            } => {
                thread.session_resumable = resumable;
                thread.steerable = steerable;
                // A steering awaiting a response in the previous session will never be answered. Return it to the queue.
                thread.requeue_pending_steer();
                // Opened a session, so the "exited immediately on launch" card from before is no longer needed.
                thread.startup_exit = None;
                // Goal operations are decided again from the new session's advertisements (none if not advertised, O17).
                thread.goal_actions.clear();
                // A launch that requested replay ends here (clear it even if the handoff failed, so the next launch does not request it).
                thread.replay_pending = false;
                // Keep sweeps of other threads from involving a just-launched session (including prewarms).
                thread.last_active_at_ms = now_unix_ms();
                // A one-line note on whether the conversation was continued. A new thread with no previous id starts silently.
                // A blank thread retired after prewarming only also has an id, but has no conversation to lose, so stay silent.
                let had_previous = thread.acp_session_id.is_some() && !thread.entries.is_empty();
                thread.session_note = if resumed {
                    Some(SharedString::from(i18n::t!("agent.session_resumed")))
                } else if had_previous {
                    Some(SharedString::from(i18n::t!("agent.session_fresh")))
                } else if thread.handoff_preamble.is_some() {
                    // Keep the "continuing in a new session" note until the preamble is sent on the next turn (O15).
                    thread.session_note.take()
                } else {
                    None
                };
                session_id_changed = thread.acp_session_id.as_deref() != Some(session_id.as_str());
                thread.acp_session_id = Some(session_id);
                thread.session_lost = false;
                // Cost baseline (O11): count from 0 for a new conversation. For a continued one, the previous cumulative total is the baseline,
                // and for the first resume after restart, use the last cumulative total in the ledger.
                if !resumed {
                    thread.usage.start_fresh();
                } else if thread.usage.needs_stored_total() {
                    let stored = match self
                        .storage
                        .as_ref()
                        .map(|storage| storage.last_session_cost(&thread.id))
                    {
                        Some(Ok(total)) => total,
                        Some(Err(error)) => {
                            eprintln!(
                                "Could not read the conversation's cumulative cost: {error:#}"
                            );
                            None
                        }
                        None => None,
                    };
                    thread.usage.resume_from(stored);
                }
                // The goal is agent-side conversation state. It clears for a new conversation; for a continued one the agent
                // re-sends it (keep showing the previous value until then).
                if !resumed {
                    thread.goal = None;
                }
            }
            // It was folded earlier above (because it must be handled outside the borrow).
            AgentEvent::SessionLost | AgentEvent::Steered { .. } => {}
            // Exited immediately after launch: show how it ended and the tail of stderr on a card (screen only, not saved).
            // The one-line failure in the transcript is written by the following `Failed` event (text without stderr).
            AgentEvent::ExitedAtStartup(exited) => {
                thread.startup_exit = Some(exited);
            }
            // Replay of a past agent-side conversation (O15). Push it **before** the transcript at the time it was opened
            // (so utterances sent while waiting for load do not break the order). Push only once per thread —
            // discard unsolicited arrivals and the second occurrence (do not show the same conversation twice).
            // Replay bodies are not streamed as live events by acp_client, so they only enter here.
            AgentEvent::HistoryReplayed { items, omitted } => {
                if std::mem::take(&mut thread.replay_pending) {
                    let mut entries = history::entries_from_replay(items, omitted);
                    entries.append(&mut thread.entries);
                    thread.entries = entries;
                    thread.last_prompt = last_prompt_from_entries(&thread.entries);
                    if let Some(tail) = thread.entries.iter().rev().find_map(|entry| match entry {
                        Entry::Agent(text) => digest_tail(text),
                        _ => None,
                    }) {
                        thread.digest = Some(tail);
                    }
                    history_replayed = true;
                }
            }
            AgentEvent::TurnStarted => {
                // ACP actually sent the prompt → start "working" here. Even if optimistic UI missed it
                // (e.g. a second turn started from a deferred prompt), reliably set `running` here.
                thread.running = true;
                thread.done = None;
                thread.session_note = None;
                if thread.turn_started_at.is_none() {
                    thread.turn_started_at = Some(std::time::Instant::now());
                }
            }
            AgentEvent::AgentChunk(text) => {
                stream_updated = true;
                // Concatenate only the **not-yet-saved** tail. Appending increments received while idle to a body saved
                // at turn end (the agent continued on its own or a background task reported) would mean those increments
                // are never written to the DB. Make them a new entry so the next save persists them.
                let tail_is_live = thread.entries.len() > thread.persisted_entries;
                match thread.entries.last_mut() {
                    Some(Entry::Agent(existing)) if tail_is_live => {
                        let mut combined = existing.to_string();
                        combined.push_str(&text);
                        *existing = combined.into();
                    }
                    _ => {
                        thread.entries.push(Entry::Agent(text.into()));
                        reveal_reset = animate_visible_stream; // type from the start only for visible new entries
                    }
                }
                ensure_reveal = animate_visible_stream;
            }
            AgentEvent::ThoughtChunk(text) => {
                stream_updated = true;
                let tail_is_live = thread.entries.len() > thread.persisted_entries;
                match thread.entries.last_mut() {
                    Some(Entry::Thinking(existing)) if tail_is_live => {
                        let mut combined = existing.to_string();
                        combined.push_str(&text);
                        *existing = combined.into();
                    }
                    _ => {
                        thread.entries.push(Entry::Thinking(text.into()));
                        reveal_reset = animate_visible_stream;
                    }
                }
                ensure_reveal = animate_visible_stream;
            }
            AgentEvent::ToolStarted(mut info) => {
                Self::seat_note_tool_started(thread, &info);
                // Collapse subagent steps under their parent. If the parent is not in the transcript (arrived first, etc.),
                // show them as normal steps (so the row does not disappear).
                if info
                    .parent
                    .as_deref()
                    .is_some_and(|parent| !has_step(&thread.entries, parent))
                {
                    info.parent = None;
                }
                thread.entries.push(build_step_entry(info));
            }
            AgentEvent::ToolUpdated(info) => {
                // Seat watcher (FLEET §5.8-4): an edit made without asking permission = a rule violation.
                if let Some(tool) = Self::seat_check_tool_updated(thread, &info) {
                    seat_violation = Some((thread.name.clone(), tool));
                }
                // Also move steps whose parent becomes known on update under the parent (only if the parent is in the transcript).
                let known_parent = info
                    .parent
                    .as_deref()
                    .filter(|parent| {
                        *parent != info.id.as_str() && has_step(&thread.entries, parent)
                    })
                    .map(SharedString::from);
                // Apply follow-up output, diffs, and paths to the most recent Step with the same id (Bash output, completion diffs).
                for entry in thread.entries.iter_mut().rev() {
                    if let Entry::Step {
                        id: Some(id),
                        tool,
                        args,
                        result,
                        result_lines,
                        diffs,
                        parent,
                    } = entry
                    {
                        if id.as_ref() == info.id.as_str() {
                            if parent.is_none() {
                                *parent = known_parent.clone();
                            }
                            if let Some(title) = &info.title {
                                if !title.is_empty() {
                                    if let Some(compact) = compact_shell_heredoc(title) {
                                        *tool = SharedString::from(compact.label());
                                        *args = SharedString::from(compact.into_content());
                                    } else {
                                        *tool = SharedString::from(title.clone());
                                    }
                                }
                            }
                            if args.is_empty() {
                                if let Some(path) = info.locations.first() {
                                    *args = SharedString::from(path.clone());
                                }
                            }
                            if !info.diffs.is_empty() {
                                *diffs = info.diffs.clone();
                            }
                            if let Some(output) = &info.output {
                                let (text, lines) = cap_output(output);
                                *result = Some(SharedString::from(text));
                                *result_lines = lines;
                            }
                            break;
                        }
                    }
                }
            }
            AgentEvent::Usage { used, size } => {
                thread.tokens_used = used.min(u32::MAX as u64) as u32;
                if size > 0 {
                    thread.tokens_max = size.min(u32::MAX as u64) as u32;
                }
                // For the active displayed thread, approach the target with count-up interpolation even while generating (so numbers rise
                // smoothly even with sparse UsageUpdates). Hidden threads and inactive windows do not need the effect,
                // so sync immediately and keep idle at 0%.
                if thread_index == active && panel_visibly_active {
                    start_token_ticker = true;
                } else {
                    thread.tokens_shown = thread.tokens_used as f32;
                }
            }
            // Conversation cumulative cost (O11). Only USD can be summed (Claude sends USD).
            AgentEvent::SessionCost { amount, currency } => {
                if currency.eq_ignore_ascii_case("USD") {
                    thread.usage.observe_total(amount);
                }
            }
            // Rate limits (O11) are per account = share one store if the key matches (applied at the end). The key is
            // the destination and env at this session's launch (R08).
            AgentEvent::RateLimits(limits) => {
                rate_limits = Some((thread.usage_key.clone(), limits));
            }
            // Tokens used by the turn (O11). Written to the ledger with cost on TurnEnded.
            AgentEvent::TurnUsage(tokens) => thread.usage.observe_tokens(tokens),
            AgentEvent::Modes { modes, current } => {
                thread.available_modes = modes
                    .into_iter()
                    .map(|(id, name)| (SharedString::from(id), SharedString::from(name)))
                    .collect();
                stocked_modes = Some((thread.stock_key.clone(), thread.available_modes.clone()));
                let advertised_current = SharedString::from(current);
                // If the permission default is "proceed without asking" (O16), a thread with no preference starts in the "don't ask"
                // mode found in the advertisements (otherwise the agent default). Chat is excluded because mycoder makes the decision there.
                if thread.permission_mode.is_empty()
                    && thread.chat.is_none()
                    && settings::bypass_permissions_by_default(cx)
                {
                    if let Some(bypass) = bypass_mode_among(&thread.available_modes) {
                        thread.permission_mode = bypass;
                    }
                }
                // Treat the thread's desired mode_id (sticky / inherited from the previous tab) as authoritative and align only **when that id is in the advertisements**.
                // Otherwise silently adopt the advertised current. Matching is exact id equality only,
                // with no room for display-name spelling differences (same approach as Zed's apply_default_config_options).
                let desired = thread.permission_mode.clone();
                let offered = !desired.is_empty()
                    && thread.available_modes.iter().any(|(id, _)| *id == desired);
                if offered {
                    if desired != advertised_current {
                        if let Some(command_tx) = &thread.command_tx {
                            command_tx
                                .unbounded_send(SessionCommand::SetMode(desired.to_string()))
                                .ok();
                        }
                    }
                    thread.current_mode_id = desired;
                } else {
                    thread.permission_mode = advertised_current.clone();
                    thread.current_mode_id = advertised_current;
                }
            }
            AgentEvent::ModeChanged(id) => {
                // Agent-initiated change. Keep the id as-is and re-derive the display name at render time.
                let id = SharedString::from(id);
                thread.permission_mode = id.clone();
                thread.current_mode_id = id;
            }
            AgentEvent::Configs(configs) => {
                // A new session advertises **its own default** as current. Taking it at face value would overwrite sticky
                // every time (the cause of "model resets on every tab open"). Treat the thread's selection as authoritative and
                // align via `set_config` **only when the same value_id is in the advertisements**.
                //
                // Match only by exact value_id equality; do not try display or family names (a spelling mismatch would
                // silently select the wrong model, so no match is safer). Otherwise adopt the advertised current.
                // At launch, acp_client has already applied preferences via `SessionPreferences` before the first prompt,
                // so normally this matches and sends nothing (SetConfig here is deferred mid-turn, too late for the first turn).
                // Mid-turn `ConfigOptionUpdate` and fallbacks for absent values handle those cases.
                thread.configs = configs;
                stocked_configs = Some((thread.stock_key.clone(), thread.configs.clone()));
                for category in [
                    ConfigCategory::Model,
                    ConfigCategory::ThoughtLevel,
                    ConfigCategory::Mode,
                ] {
                    let desired = match category {
                        ConfigCategory::Model => thread.model.clone(),
                        ConfigCategory::ThoughtLevel => thread.effort.clone(),
                        // For agents with ACP modes, do not show the config-side Mode (avoid duplicate advertisement).
                        ConfigCategory::Mode if thread.available_modes.is_empty() => {
                            thread.permission_mode.clone()
                        }
                        ConfigCategory::Mode | ConfigCategory::Other => continue,
                    };
                    // Extract "is desired advertised / what is the advertised current" without leaving a borrow.
                    let Some((offered, advertised_current)) = thread
                        .configs
                        .iter()
                        .find(|config| config.category == category)
                        .map(|config| {
                            let offered = !desired.is_empty()
                                && config.offers(&ConfigValue::Id(desired.to_string()));
                            (offered, SharedString::from(config.current().to_stored()))
                        })
                    else {
                        continue;
                    };
                    if offered {
                        if advertised_current != desired {
                            send_set_config(thread, category, &desired);
                        }
                    } else {
                        // Unset, or a value_id this agent does not offer → adopt the advertised current.
                        match category {
                            ConfigCategory::Model => thread.model = advertised_current,
                            ConfigCategory::ThoughtLevel => thread.effort = advertised_current,
                            ConfigCategory::Mode => thread.permission_mode = advertised_current,
                            ConfigCategory::Other => {}
                        }
                    }
                }
                adopt_advertised_options(thread);
            }
            AgentEvent::Plan(items) => {
                // Plans arrive in full every time (ACP spec), so **replace** them. The persistent checklist follows.
                thread.plan = items;
            }
            AgentEvent::Commands(commands) => {
                // The slash command list also arrives in full every time = replace it (O2). Record it in stock too,
                // for `/` completion in tabs of the same agent that have no session yet.
                thread.commands = commands;
                stocked_commands = Some((thread.agent.clone(), thread.commands.clone()));
            }
            AgentEvent::TitleChanged(title) => {
                // The agent set a conversation title (Claude a few seconds after turn end, Codex via /rename, etc.).
                // Never run our own naming (a `claude -p` child process, etc.) for this agent again.
                titled_by_agent = Some(thread.agent.clone());
                // Do not overwrite human-given names (rename modal, pinned threads). Also leave alone agents with auto-naming
                // turned off (agent-side naming is a form of auto-naming too).
                // null (name cleared) does nothing = keep the current name. Reverting to the default would erase the existing
                // name, and re-naming it ourselves would cost extra.
                let auto_name = settings::get(cx).agent_auto_name;
                if let Some(title) = title.as_deref().and_then(agent_title_for_tab) {
                    if auto_name && !thread.name_is_custom && thread.name != title {
                        thread.name = title.clone();
                        agent_renamed = Some(title);
                    }
                }
            }
            AgentEvent::GoalChanged(goal) => thread.goal = goal,
            AgentEvent::GoalControls(actions) => thread.goal_actions = actions,
            AgentEvent::ElicitationRequest {
                message,
                fields,
                respond,
            } => {
                // A question with choices. Show a card above the composer until answered (Blocked, like a permission card).
                thread.digest = digest_tail(&message).or(thread.digest.take());
                thread.pending_elicitation = Some(PendingElicitation::new(
                    &thread.id,
                    message,
                    fields,
                    respond,
                    &self.theme,
                    thread.color,
                    cx,
                ));
            }
            AgentEvent::PermissionRequest {
                title,
                kind,
                paths,
                diffs,
                raw_input,
                mut options,
                tool_call_id,
                mcp_tool,
                respond,
            } => {
                // Codex MCP approvals arrive as Execute. Distinguish them from shell and confirm unknown MCPs.
                // For our own read-only tools only, use the argument path and pass "is it an attachment" to normal adjudication.
                let (kind, paths) = if mcp_tool && thread.chat.is_some() {
                    let input = raw_input
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
                    if let Some(input) = input.filter(|input| {
                        input["server"] == "mycoder_chat"
                            && matches!(
                                input["tool"].as_str(),
                                Some("read_file" | "list_files" | "search")
                            )
                    }) {
                        let paths = input["arguments"]["path"]
                            .as_str()
                            .map(|path| vec![path.to_string()])
                            .unwrap_or(paths);
                        (Some(acp_client::ToolCallKind::Read), paths)
                    } else {
                        (Some(acp_client::ToolCallKind::Other), paths)
                    }
                } else {
                    (kind, paths)
                };
                // Chat adjudicates with "passing a file = telling the agent it may touch it" (`chat.rs`); otherwise `None`.
                let connector_decision = Self::connector_permission(thread, &title, cx);
                let connector_decided = connector_decision.is_some();
                let chat_permission = connector_decision
                    .or_else(|| Self::chat_permission(thread, kind, &paths))
                    .or_else(|| {
                        Self::seat_permission(thread, kind, &title, &tool_call_id, mcp_tool)
                    });
                // Take the checkpoint here **before anything is written** (M12-2). Same path for manual and automatic Allow.
                // Always read the full pre-change content **from disk**. In an Edit tool, the diff's old_text is only
                // **a fragment of the replacement hunk**; saving it as full content would make restore overwrite the file with the fragment
                // (actual damage on 2026-08-28: agent_panel.rs went from 8700 lines to 5). Unreadable =
                // absent at checkpoint time (new file), so leave None (restore deletes it).
                // Reads/writes run in the background (Host cannot be used on the UI thread) and the automatic Allow response is sent
                // **after** the snapshot completes (read before the agent writes, avoiding a race).
                if !diffs.is_empty() {
                    // Colored links (M12-4) are recorded immediately.
                    let files: Vec<std::path::PathBuf> = diffs
                        .iter()
                        .map(|diff| std::path::PathBuf::from(&diff.path))
                        .collect();
                    for file in &files {
                        if !thread.touched_files.contains(file) {
                            thread.touched_files.push(file.clone());
                        }
                    }
                    files_touched = Some((files, thread.color));
                }
                // While bypass permissions is selected, auto-Allow in the UI too. The `set_mode` update on the agent side
                // has a race (the first turn or a mid-turn switch keeps the default mode until the next turn, JOURNAL 2026-08-28),
                // so do not block the user on permission requests arriving in that window.
                // Respond after the snapshot completes; the checkpoint path is shared with automatic Allow via env.
                let bypass_mode = is_bypass_mode(&thread.permission_mode);
                let mut auto_allow =
                    bypass_mode || std::env::var_os("MYCODER_AUTO_ALLOW").is_some();
                let mut auto_choice = options
                    .iter()
                    .position(|option| {
                        matches!(
                            option.kind,
                            PermissionKind::Allow | PermissionKind::AllowAlways
                        )
                    })
                    .unwrap_or(0);
                let mut snapshot_paths: Vec<std::path::PathBuf> = diffs
                    .iter()
                    .map(|diff| std::path::PathBuf::from(&diff.path))
                    .collect();
                let mut chat_grantable = Vec::new();
                match chat_permission {
                    None => {}
                    // Answer with a **one-time** allowance. Returning "Always allow" would make the agent change its own permission mode,
                    // so future requests would stop coming here (mycoder keeps the decision).
                    Some(chat::ChatPermission::Allow) => {
                        auto_allow = true;
                        auto_choice = options
                            .iter()
                            .position(|option| option.kind == PermissionKind::Allow)
                            .unwrap_or(auto_choice);
                    }
                    Some(chat::ChatPermission::Deny { notice }) => {
                        auto_allow = true;
                        auto_choice = options
                            .iter()
                            .position(|option| option.kind == PermissionKind::Reject)
                            .or_else(|| {
                                options
                                    .iter()
                                    .position(|option| option.kind == PermissionKind::RejectAlways)
                            })
                            .unwrap_or(options.len().saturating_sub(1));
                        snapshot_paths.clear(); // not allowing the write, so no need to keep the record
                        thread
                            .entries
                            .push(Entry::Agent(SharedString::from(notice)));
                        permission_waiting = false;
                    }
                    Some(chat::ChatPermission::Ask { grantable }) => {
                        auto_allow = false;
                        // In Chat, "Always allow" means "allow from now on in this chat" (mycoder remembers
                        // write permission for attachments). Do not show it for requests with nothing to remember.
                        // **Do not remove choices** — the response uses an index into the agent's advertised order,
                        // so filtering would select a different option. Hiding is decided at render time.
                        for option in &mut options {
                            if option.kind == PermissionKind::AllowAlways {
                                option.label =
                                    if settings_core::parse_connector_tool(&title).is_some() {
                                        i18n::t!("chat.connector_always_allow")
                                    } else {
                                        i18n::t!("chat.allow_in_this_chat")
                                    };
                            }
                        }
                        chat_grantable = grantable;
                    }
                }
                if auto_allow && (thread.chat.is_some() || connector_decided) {
                    permission_waiting = false; // we did not ask, so do not play the "awaiting approval" sound
                }
                let storage = self.storage.clone();
                let host = self.dest_host.clone();
                let thread_id = thread.id.clone();
                let label =
                    i18n::t!("agent.permission_files", "title" => title, "n" => diffs.len());
                if !auto_allow {
                    // Transition snapshot (P1 material ①): Blocked = what approval is pending.
                    thread.digest = Some(flatten_digest_line(&title));
                    thread.pending_permission = Some(PendingPermission {
                        remote_id: new_thread_id(),
                        title: SharedString::from(title),
                        diffs,
                        raw_input: raw_input.map(SharedString::from),
                        options,
                        respond: respond.clone(),
                        since: std::time::Instant::now(),
                        chat_grantable,
                    });
                }
                if !snapshot_paths.is_empty() && storage.is_some() {
                    let entry_label = label.clone();
                    let thread_id_for_entry = thread_id.clone();
                    cx.spawn(async move |panel, cx| {
                        let checkpoint_id =
                            cx.background_executor()
                                .spawn(async move {
                                    let blobs = storage::default_blobs_dir()?;
                                    let storage = storage?;
                                    let snapshot: Vec<(std::path::PathBuf, Option<String>)> =
                                        snapshot_paths
                                            .into_iter()
                                            .map(|path| {
                                                // Read the full text from disk now, before anything is written (old_text can be
                                                // a fragment, so do not use it).
                                                let content = host.read_file(&path).ok().and_then(
                                                    |content| String::from_utf8(content.bytes).ok(),
                                                );
                                                (path, content)
                                            })
                                            .collect();
                                    storage
                                        .save_checkpoint(&thread_id, &label, snapshot, &blobs)
                                        .ok()
                                })
                                .await;
                        // Respond with Allow after the snapshot completes (automatic Allow case).
                        if auto_allow {
                            respond.unbounded_send(auto_choice).ok();
                        }
                        if let Some(id) = checkpoint_id {
                            let _ = panel.update(cx, |panel, cx| {
                                if let Some(thread) = panel
                                    .threads
                                    .iter_mut()
                                    .find(|thread| thread.id == thread_id_for_entry)
                                {
                                    thread.entries.push(Entry::Checkpoint {
                                        id,
                                        label: SharedString::from(entry_label),
                                    });
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .detach();
                } else if auto_allow {
                    respond.unbounded_send(auto_choice).ok();
                }
                // The turn stays active while awaiting approval (`running` stays set; the praying mascot shows "waiting").
            }
            AgentEvent::TurnEnded { reason } => {
                // Persist entries accumulated in this turn to the DB (M12-1).
                // (while `thread` is borrowed, route to a later stage via the index)
                thread.running = false;
                thread.pending_permission = None; // just in case (normally cleared when responding)
                                                  // Light the "unseen" mark on threads not being viewed (kept until viewed).
                                                  // Even an open tab counts as unseen if it is in a background project, a hidden panel,
                                                  // or another window. Only the currently viewed thread goes straight to Idle.
                if thread_index != active || !panel_visibly_active {
                    thread.done = Some(reason);
                    thread.done_at = Some(std::time::Instant::now());
                }
                // Transition snapshot (P1 material ②): Done = last one or two sentences of the final message.
                // A turn with no body (tools only, etc.) keeps the previous digest.
                let tail = thread.entries.iter().rev().find_map(|entry| match entry {
                    Entry::Agent(text) => digest_tail(text),
                    _ => None,
                });
                if tail.is_some() {
                    thread.digest = tail;
                }
                // The mascot celebrates on **normal completion** of the active thread (a few seconds only); no celebration on interrupt/failure.
                celebrate_now = thread_index == active && reason == TurnEnd::Completed;
            }
            // A notice that is not a failure (e.g. could not pass MCP servers). Emit one line; do not touch running state.
            AgentEvent::Notice(message) => {
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(message)));
            }
            // Relaunching a process that failed to load claude.ai connectors / still failed after relaunch
            // (Chat and acp_client handle the re-send). Do not touch running state (the turn continues).
            // acp_client uses the state itself for decisions (the UI only shows the two notices above).
            AgentEvent::Connectors(_) => {}
            AgentEvent::ConnectorsReconnecting => {
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(i18n::t!(
                        "agent.connectors_reconnecting"
                    ))));
            }
            AgentEvent::ConnectorsUnavailable => {
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(i18n::t!(
                        "agent.connectors_unavailable"
                    ))));
            }
            // Variables not read from task.env because the connection is passed instead (issue #38 H3). Running state is untouched.
            AgentEvent::TaskEnvSkipped(names) => {
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(i18n::t!(
                        "agent.connection_task_env_skipped",
                        "names" => names.join(", ")
                    ))));
            }
            // Not logged in. Let the user choose a method (no failure line; the session is waiting).
            AgentEvent::AuthRequired { choices, detail } => {
                thread.auth_required = true;
                thread.auth_choices = choices;
                // It was running = the sent utterance was rejected. Prewarm rejections produce no notice and no re-send.
                let refused_prompt = std::mem::take(&mut thread.running);
                thread.auth_resend |= refused_prompt;
                thread.pending_permission = None;
                thread.pending_elicitation = None;
                // `None` = notice for a discarded prompt (leave the in-progress login as-is); with a reason = it failed.
                if detail.is_some() {
                    thread.auth_detail = detail;
                    thread.auth_login = None;
                }
                if refused_prompt && (thread_index != active || !panel_visibly_active) {
                    thread.done = Some(TurnEnd::Interrupted);
                    thread.done_at = Some(std::time::Instant::now());
                }
            }
            AgentEvent::AuthLoginUrl(url) => {
                if let Some(login) = thread.auth_login.as_mut() {
                    login.url = Some(url);
                }
            }
            AgentEvent::AuthLoginCompleted => {
                thread.auth_required = false;
                thread.auth_choices.clear();
                thread.auth_login = None;
                thread.auth_detail = None;
                logged_in = std::mem::take(&mut thread.auth_resend);
            }
            AgentEvent::Failed(error) => {
                // Transition snapshot (P1 material ③): Failed = error string (flattened to one line).
                thread.digest = digest_tail(&error).or(thread.digest.take());
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(i18n::t!(
                        "agent.error_prefix",
                        "message" => &error
                    ))));
                thread.running = false;
                // Treat expired auth (OAuth revocation, etc.) separately from normal failures: show a "re-login required" card
                // above the composer. **Do not discard the session**: claude-agent-acp remembers this session as a
                // "sign-out respawn" and, on the next prompt after the user re-logs in, rebuilds the Claude session with
                // `resume` (context continues). Killing the process would destroy that path ourselves
                // (adapter 0.75.1's `respawnSignedOutSession`).
                if acp_client::is_auth_failure(&error) {
                    thread.auth_required = true;
                    thread.auth_resend = true;
                    thread.pending_permission = None;
                    thread.pending_elicitation = None;
                }
                // A session end (query stream died, abnormal process exit, resume failure) means any further send to the same
                // channel is rejected, so discard it here and launch a new process on the next send.
                if acp_client::is_session_ended(&error) {
                    thread.command_tx = None;
                }
                // A failure is also an "ending requiring attention" = light background threads as Done (interrupted).
                if thread_index != active || !panel_visibly_active {
                    thread.done = Some(TurnEnd::Interrupted);
                    thread.done_at = Some(std::time::Instant::now());
                }
            }
        }
        self.persist_unseen_changes();
        // Also persist continued conversations: when opening a past agent-side conversation (O15), only after load succeeds does
        // this id become a mycoder conversation (on failure only the new id remains and the original stays in the list).
        if session_id_changed || resumed_session {
            self.persist_session_id(thread_index);
        }
        if history_replayed {
            // Keep the replayed conversation as the mycoder thread's body (readable from DB after restart, included in full-text
            // search). Mid-turn, leave persistence to the end-of-turn save so partial bodies are not written.
            if self
                .threads
                .get(thread_index)
                .is_some_and(|thread| !thread.running)
            {
                self.persist_thread(thread_index);
            }
            if thread_index == active {
                self.reset_transcript_list(true);
                self.refresh_transcript_search(cx);
            }
        }
        if let Some((files, color)) = files_touched {
            cx.emit(PanelEvent::FilesTouched { files, color });
        }
        if let Some((thread, tool)) = seat_violation {
            // Stop the turn before notifying (otherwise the same violation keeps happening).
            self.cancel_turn(thread_index, cx);
            cx.emit(PanelEvent::SeatViolation {
                thread,
                tool: SharedString::from(tool),
            });
        }
        if turn_finished {
            // Completion sound (when enabled and only on success).
            if turn_succeeded {
                self.ring_done(thread_index, cx);
            }
            self.sync_running_registry(cx); // reflect running → completed in the dashboard (M12-12)
            self.persist_thread(thread_index); // persist the finalized turn to the DB (M12-1)
            self.record_turn_usage(thread_index, cx); // record tokens and cost in the ledger (O11)
            self.maybe_auto_name(thread_index, cx); // after the first turn, ask AI for a title if still default (#6)
            self.maybe_tier2_summary(thread_index, cx); // ✳ one-line summary (P4, only on Done/Failed transitions)
            if let Some(thread) = self.threads.get(thread_index) {
                let elapsed = thread
                    .turn_started_at
                    .map(|at| human_elapsed(at.elapsed().as_secs()))
                    .unwrap_or_default();
                // In-window toast text, worded by outcome (it used to say "completed" even when launch failed;
                // OS notifications were already distinguished via `AgentAlert::from_outcome`).
                let summary = match turn_outcome {
                    TurnOutcome::Failed => {
                        SharedString::from(i18n::t!("agent.turn_failed", "elapsed" => elapsed))
                    }
                    TurnOutcome::Interrupted => {
                        SharedString::from(i18n::t!("agent.turn_interrupted", "elapsed" => elapsed))
                    }
                    TurnOutcome::Completed if thread.touched_files.is_empty() => {
                        SharedString::from(i18n::t!("agent.done", "elapsed" => elapsed))
                    }
                    TurnOutcome::Completed => SharedString::from(
                        i18n::t!("agent.done_touched", "elapsed" => elapsed, "n" => thread.touched_files.len()),
                    ),
                };
                cx.emit(PanelEvent::TurnEnded {
                    thread: thread.name.clone(),
                    thread_id: SharedString::from(thread.id.clone()),
                    color: thread.color,
                    summary,
                    digest: thread.digest.clone(),
                    outcome: turn_outcome,
                    muted: thread.muted,
                });
            }
        }
        if turn_finished {
            self.preview_exists.borrow_mut().clear();
            self.refresh_chat_rows(cx);
            self.refresh_transcript_search(cx); // conversation grew, so recount matches
            if let Some(thread) = self.threads.get_mut(thread_index) {
                thread.last_active_at_ms = now_unix_ms();
            }
            self.schedule_idle_agent_sweep(cx);
        }
        // A prewarmed session with no send never gets a turn-end. Schedule a sweep as soon as it launches too.
        if session_started {
            self.schedule_idle_agent_sweep(cx);
        }
        if permission_waiting {
            self.sync_running_registry(cx); // immediately reflect Blocked in the rail/footer/⌘O rollup
            self.ring_waiting(thread_index, cx);
            if let Some(thread) = self.threads.get(thread_index) {
                cx.emit(PanelEvent::PermissionWaiting {
                    thread: thread.name.clone(),
                    thread_id: SharedString::from(thread.id.clone()),
                    thread_index,
                    color: thread.color,
                    title: thread
                        .pending_permission
                        .as_ref()
                        .map(|pending| pending.title.clone())
                        .unwrap_or_default(),
                    muted: thread.muted,
                });
            }
        }
        if elicitation_waiting {
            self.sync_running_registry(cx); // immediately reflect Blocked (awaiting answer) in the rail/footer/⌘O
            self.ring_waiting(thread_index, cx);
            // Put it on the same net as pending approvals (toast, statusbar waiting indicator, Action Required, badge, OS notification, O12).
            if let Some(thread) = self.threads.get(thread_index) {
                cx.emit(PanelEvent::QuestionWaiting {
                    thread: thread.name.clone(),
                    thread_id: SharedString::from(thread.id.clone()),
                    thread_index,
                    color: thread.color,
                    message: thread
                        .pending_elicitation
                        .as_ref()
                        .map(|pending| pending.message.clone())
                        .unwrap_or_default(),
                    muted: thread.muted,
                });
            }
        }
        if start_token_ticker {
            self.ensure_token_ticker(cx);
        }
        if celebrate_now {
            self.start_celebrate(cx);
        }
        if stream_updated && thread_index == active {
            // Tail-following is done by `FollowMode::Tail` in prepaint (sticks only when at the bottom, stops when scrolling back).
            self.sync_live_reveal(reveal_reset, ensure_reveal, cx);
        }
        // Immediately reflect turn start (real ACP send) in the rail/footer/⌘O rollup (light "working").
        if turn_started {
            self.sync_running_registry(cx);
        }
        // On turn completion, auto-flush the next queued prompt for that thread (queue → new turn).
        // The send targets the thread (does not change the displayed tab), so flush on completion even in a background tab.
        if turn_finished {
            self.flush_queued_prompt_at(thread_index, cx);
        }
        // Login succeeded: re-send the last rejected utterance to the same session.
        if logged_in {
            self.resend_last_prompt_at(thread_index, cx);
        }
        if let Some((key, configs)) = stocked_configs {
            let key = key.unwrap_or_else(|| self.prospective_stock_key_at(thread_index, cx));
            self.catalog.entry(key.clone()).or_default().configs = configs.clone();
            cx.default_global::<AgentStock>()
                .catalog
                .entry(key)
                .or_default()
                .configs = configs;
        }
        if let Some((key, modes)) = stocked_modes {
            let key = key.unwrap_or_else(|| self.prospective_stock_key_at(thread_index, cx));
            self.catalog.entry(key.clone()).or_default().modes = modes.clone();
            cx.default_global::<AgentStock>()
                .catalog
                .entry(key)
                .or_default()
                .modes = modes;
        }
        if let Some((agent, commands)) = stocked_commands {
            self.harness_stock
                .entry(agent.clone())
                .or_default()
                .commands = commands.clone();
            cx.default_global::<AgentStock>()
                .harness
                .entry(agent)
                .or_default()
                .commands = commands;
        }
        if let Some((key, limits)) = rate_limits {
            // The key is "agent + location + auth environment" (R08; do not mix in SSH-host or other-environment values).
            // Use the launch-time key (rebuilding from current settings would put values from the pre-switch session
            // into the new key).
            let key = key.unwrap_or_else(|| self.prospective_usage_key(thread_index, cx));
            // `default_global` wakes observers (statusbars in all windows), so call it only when the value changed.
            cx.default_global::<usage::UsageLimits>()
                .record(key, limits, now_unix_ms());
        }
        if let Some(agent) = titled_by_agent {
            self.harness_stock
                .entry(agent.clone())
                .or_default()
                .sends_titles = true;
            cx.default_global::<AgentStock>()
                .harness
                .entry(agent)
                .or_default()
                .sends_titles = true;
        }
        if let Some(name) = agent_renamed {
            // Same exit path as auto-naming (Task name handoff, list refresh). Save metadata only — a title may arrive
            // mid-turn (Codex sends a provisional name near the end of the first turn), and writing bodies too would leave
            // truncated generated text in the DB.
            cx.emit(PanelEvent::ThreadAutoNamed { name });
            self.persist_thread_meta(thread_index);
            self.refresh_chat_rows(cx);
            self.sync_running_registry(cx);
        }
        cx.notify();
    }
}
