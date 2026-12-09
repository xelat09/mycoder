use super::*;

/// Log the exact reason an agent could not start in this panel.
///
/// A missing/default-disabled agent, a reduced GUI PATH and a missing auth file all used to look
/// identical in the UI ("nothing happens"): no session means no advertisements (locked pills) and
/// no channel for the prompt. The log goes to the GUI-launch log file as well as to stderr.
pub(crate) fn report_launch_failure(
    context: &str,
    panel: &AgentPanel,
    thread_index: usize,
    error: &str,
) {
    let thread = panel.threads.get(thread_index);
    eprintln!(
        "[agent-panel] {context}: thread={} agent={} cwd={:?} error={error}",
        thread.map(|thread| thread.id.as_str()).unwrap_or("?"),
        thread.map(|thread| thread.agent.as_ref()).unwrap_or("?"),
        panel.dest_cwd,
    );
}

impl AgentPanel {
    /// Interrupt the running turn. Sends ACP's `session/cancel` and waits for the agent to
    /// return `StopReason::Cancelled` (folded as `TurnEnded { Interrupted }`).
    ///
    /// The key point is to **fold locally when sending fails**. If the session is already dead, the notification goes
    /// nowhere and no terminal event ever arrives, leaving the thread "working" forever (a real M14 bug).
    pub fn cancel_turn(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let sent = self
            .threads
            .get(thread_index)
            .filter(|thread| thread.running)
            .and_then(|thread| thread.command_tx.as_ref())
            .is_some_and(|command_tx| {
                command_tx
                    .unbounded_send(acp_client::SessionCommand::Cancel)
                    .is_ok()
            });
        if sent {
            // Wait for the response (Cancelled). The UI stays "working", so double-pressing is harmless.
            return;
        }
        self.abandon_turn(thread_index, &i18n::t!("agent.err_cancel_session_lost"), cx);
    }

    /// Reconnect from the "re-login required" card: re-send the latest user instruction to the **same ACP session**
    /// (pressed after the user re-logs in via terminal). The adapter uses this prompt as the cue to rebuild the Claude
    /// session with `resume`, preserving context. If the send channel is already gone,
    /// the lazy start in [`Self::send_prompt_text`] launches a new process (context starts fresh then).
    /// Attached context is re-added on send, so send the display instruction text rather than a transparent prompt.
    /// If there is no instruction, just close the card.
    ///
    /// For agents that log in via ACP (with advertised methods), assume the user fixes login or env vars externally before pressing,
    /// and **relaunch the process** (sending to a login-waiting process drops the prompt and cannot reread env vars).
    /// The conversation continues via `session/load`.
    pub(crate) fn reconnect_after_auth(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        if let Some(thread) = self
            .threads
            .get_mut(active)
            .filter(|thread| !thread.auth_choices.is_empty())
        {
            thread.command_tx = None;
            thread.session_serial = 0;
        }
        self.dismiss_auth_card(cx);
        self.resend_last_prompt_at(active, cx);
    }

    /// Close the "re-login required" card (the session stays; the next send will reconnect).
    /// If a login is in progress, **cancel it**: discard the send channel and stop the whole process (do not keep waiting for the browser).
    pub(crate) fn dismiss_auth_card(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.auth_required = false;
            thread.auth_detail = None;
            thread.auth_resend = false;
            if thread.auth_login.take().is_some() {
                thread.command_tx = None;
                thread.session_serial = 0;
            }
        }
        cx.notify();
    }

    /// A method button on the card: start login in that session. If there is no session, relaunch one
    /// (the same list of methods arrives again once it opens).
    pub(crate) fn start_auth_login(
        &mut self,
        choice: acp_client::AuthChoice,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let sent = self.threads.get_mut(active).is_some_and(|thread| {
            let sent = thread.command_tx.as_ref().is_some_and(|command_tx| {
                command_tx
                    .unbounded_send(SessionCommand::Authenticate(choice.id.clone()))
                    .is_ok()
            });
            if sent {
                thread.auth_detail = None;
                thread.auth_login = Some(AuthLogin {
                    method: choice.name.clone(),
                    url: None,
                });
            }
            sent
        });
        if sent {
            cx.notify();
        } else {
            self.reconnect_after_auth(cx);
        }
    }

    /// Re-send the last utterance to that thread. Utterances with no reply (session could not open) are
    /// removed from the transcript so only one remains. No-op if there is no utterance.
    pub(crate) fn resend_last_prompt_at(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        let last_prompt = thread.entries.iter().rev().find_map(|entry| match entry {
            Entry::User(text) => Some(text.to_string()),
            _ => None,
        });
        if matches!(thread.entries.last(), Some(Entry::User(_))) {
            thread.entries.pop();
        }
        if let Some(prompt) = last_prompt {
            self.send_prompt_entry(thread_index, prompt, None, cx);
        }
    }

    /// Interrupt all running threads in this panel (formation cell's "Stop agent", 2026-07-27).
    /// Returns the number stopped (0 = none were running).
    pub fn cancel_all_turns(&mut self, cx: &mut Context<Self>) -> usize {
        let running: Vec<usize> = self
            .threads
            .iter()
            .enumerate()
            .filter(|(_, thread)| thread.running)
            .map(|(index, _)| index)
            .collect();
        for index in &running {
            self.cancel_turn(*index, cx);
        }
        running.len()
    }

    /// Whether any thread in this panel is running (decides whether the formation cell's cleanup menu shows "Stop").
    pub fn has_running_thread(&self) -> bool {
        self.threads.iter().any(|thread| thread.running)
    }

    /// Cleanup when a session's event pump ends (i.e. the session ended). If `serial` differs
    /// from the current session, it is an old pump's echo, so do nothing (do not involve the
    /// replacement launched right after folding). Discard the send channel, fold the turn if running, and raise the disconnect banner.
    pub(crate) fn session_ended(&mut self, thread_id: &str, serial: u64, cx: &mut Context<Self>) {
        let Some(index) = self.thread_index_by_id(thread_id) else {
            return; // the thread was closed
        };
        let Some(thread) = self.threads.get_mut(index) else {
            return;
        };
        if thread.session_serial != serial {
            return;
        }
        thread.command_tx = None;
        thread.session_lost = true;
        // The pending login ended with the process (the user can choose a method again).
        thread.auth_login = None;
        // The "resuming…" note no longer applies (the disconnect mark and card appear instead).
        thread.session_note = None;
        thread.requeue_pending_steer();
        self.tidy_chat_dir(index);
        // Folding when a turn ended without a terminal event (no-op if running=false).
        self.abandon_turn(index, &i18n::t!("agent.err_session_ended"), cx);
        self.sync_running_registry(cx);
        cx.notify();
    }

    /// The transport to the agent closed (SSH disconnect or process exit). Discard the send channel, fold the turn if running,
    /// and show a "disconnected" banner plus a resume button just above the composer. The next send automatically
    /// relaunches (the previous conversation continues via `session/load`), so the button is for "resume now without sending".
    pub(crate) fn on_session_lost(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        thread.command_tx = None;
        thread.session_lost = true;
        thread.session_note = None;
        thread.requeue_pending_steer();
        let message = self.session_lost_reason();
        self.abandon_turn(thread_index, &message, cx);
        self.sync_running_registry(cx);
        cx.notify();
    }

    /// One line left in the transcript when the session dropped mid-turn (it was the process that died).
    pub(crate) fn session_lost_reason(&self) -> String {
        i18n::t!("agent.err_session_lost_process")
    }

    /// Text for the session-disconnected mark (the banner just above the composer).
    pub(crate) fn session_lost_banner_text(&self) -> String {
        i18n::t!("agent.session_lost_banner_local")
    }

    /// The "Resume" button: relaunch the agent without waiting for a send. The previous conversation continues via `session/load`,
    /// and the result (continued or not) is reported in a one-line note via `SessionStarted`.
    pub(crate) fn resume_session(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let Some(cwd) = self.session_cwd(thread_index) else {
            self.fail_turn(thread_index, &i18n::t!("agent.err_no_project"), cx);
            return;
        };
        let already_running = self
            .threads
            .get(thread_index)
            .is_some_and(|thread| thread.command_tx.is_some());
        if already_running {
            return;
        }
        match self.start_session(thread_index, cwd, cx) {
            Ok((command_tx, serial, usage_key)) => {
                if let Some(thread) = self.threads.get_mut(thread_index) {
                    thread.command_tx = Some(command_tx);
                    thread.session_serial = serial;
                    thread.usage_key = Some(usage_key);
                    thread.session_lost = false;
                    thread.session_seated = thread.seat.is_some();
                    thread.session_note =
                        Some(SharedString::from(i18n::t!("agent.session_resuming")));
                }
            }
            Err(message) => {
                report_launch_failure("resume", self, thread_index, &message);
                self.fail_turn(thread_index, &message, cx)
            }
        }
        cx.notify();
    }

    /// Schedule a prewarm of the active thread's ACP session **without waiting for a send**.
    ///
    /// ACP does not advertise models/permission modes until a session opens. To break "the pill is empty and unclickable until send",
    /// we must **connect first**, as Zed does (Zed calls `AgentConnectionStore::request_connection` when creating a
    /// `ConversationView` and does not draw the pill at all until connected).
    /// For mycoder one thread = one process, so prewarm only the **one panel a human is viewing**.
    ///
    /// The delay avoids launching processes for tabs merely passed through when switching rapidly
    /// (generation numbers ensure only the last reservation survives).
    pub(crate) fn schedule_prewarm(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.prewarm_target(cx) else {
            return;
        };
        self.prewarm_gen = self.prewarm_gen.wrapping_add(1);
        let generation = self.prewarm_gen;
        cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(PREWARM_DELAY).await;
            panel
                .update(cx, |panel, cx| {
                    // If we moved to another project while waiting, do not launch.
                    if panel.prewarm_gen == generation && panel.prewarm_on_screen {
                        panel.prewarm_thread(&thread_id, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Whether a human is viewing this panel (i.e. whether prewarming is allowed here).
    pub fn is_on_screen(&self) -> bool {
        self.prewarm_on_screen
    }

    /// Receive whether a human is viewing this panel. Schedule prewarm only once it becomes visible.
    /// Do not stop an already-running session (so it is ready on return; leave reclamation to the idle valve).
    pub fn set_on_screen(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        if self.prewarm_on_screen == on_screen {
            return;
        }
        self.prewarm_on_screen = on_screen;
        if on_screen {
            self.schedule_prewarm(cx);
        }
    }

    /// Target of prewarm (the active thread's id). `None` when there is no target:
    /// Fleet Task cell / panel not viewed / no destination / disabled in settings / already connected / already attempted for this destination.
    pub(crate) fn prewarm_target(&self, cx: &App) -> Option<String> {
        if !self.prewarm_allowed
            || !self.prewarm_on_screen
            || self.dest_cwd.is_none()
            || !settings::get(cx).agent_prewarm
        {
            return None;
        }
        let thread = self.threads.get(self.active)?;
        if thread.command_tx.is_some() || self.prewarmed.contains(&thread.id) {
            return None;
        }
        Some(thread.id.clone())
    }

    /// Execute a scheduled prewarm. It must fail **quietly** — the user asked for nothing, so
    /// do not put "agent not installed" or launch failures into the transcript (a send will surface them via the same path anyway).
    /// One successful launch per thread (do not retry after it dies; the "Resume" chip above the composer handles that).
    /// If refused **before launching** (disabled, not installed, etc.), leave no attempt mark — otherwise the tab would never
    /// be retried after enabling/installing, leaving pills (model etc.) empty until the first send
    /// (2026-10-21: an update turned all agents off, and re-enabling did not populate the list). The refusal is a synchronous
    /// failure returned before PATH lookup, so retrying on the next trigger (settings change, tab switch) is cheap.
    pub(crate) fn prewarm_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(index) = self.thread_index_by_id(thread_id) else {
            return; // closed between scheduling and execution
        };
        let Some(cwd) = self.dest_cwd.clone() else {
            return;
        };
        if self
            .threads
            .get(index)
            .is_none_or(|thread| thread.command_tx.is_some())
        {
            return; // already connected (a send launched it first, etc.)
        }
        // Do not prewarm agents that download a binary on first use (H2-b): silently downloading tens or hundreds of MB
        // for a merely-viewed tab is wrong (the first send shows that it is downloading before doing so).
        if self.needs_binary_deploy(index, cx) {
            return;
        }
        if !self.prewarmed.insert(thread_id.to_string()) {
            return;
        }
        match self.start_session(index, cwd, cx) {
            Ok((command_tx, serial, usage_key)) => {
                if let Some(thread) = self.threads.get_mut(index) {
                    thread.command_tx = Some(command_tx);
                    thread.session_serial = serial;
                    thread.usage_key = Some(usage_key);
                    thread.session_lost = false;
                    thread.session_used = false;
                    thread.session_seated = thread.seat.is_some();
                }
                self.prewarm_order.retain(|id| id != thread_id);
                self.prewarm_order.push(thread_id.to_string());
                self.retire_idle_prewarms();
                cx.notify();
            }
            Err(message) => {
                // Disabled or not installed. Stay silent in the UI and clear the mark so it can
                // be retried once enabled; log the cause so a broken setup is diagnosable.
                report_launch_failure("prewarm", self, index, &message);
                self.prewarmed.remove(thread_id);
            }
        }
    }

    /// Dev only (`MYCODER_AGENT_START_PROBE`): set the current thread to `agent` and launch only the session
    /// (no prompt sent). If launch fails, emit a one-line failure just like "Resume".
    #[cfg(debug_assertions)]
    pub(crate) fn debug_start_session(&mut self, agent: &str, cx: &mut Context<Self>) {
        let index = self.active;
        let Some(thread) = self.threads.get_mut(index) else {
            return;
        };
        thread.agent = SharedString::from(agent.to_string());
        apply_agent_sticky(thread, cx);
        let Some(cwd) = self.session_cwd(index) else {
            self.fail_turn(index, &i18n::t!("agent.err_no_project"), cx);
            return;
        };
        match self.start_session(index, cwd, cx) {
            Ok((command_tx, serial, usage_key)) => {
                if let Some(thread) = self.threads.get_mut(index) {
                    thread.command_tx = Some(command_tx);
                    thread.session_serial = serial;
                    thread.usage_key = Some(usage_key);
                    thread.session_lost = false;
                }
            }
            Err(message) => {
                report_launch_failure("probe", self, index, &message);
                self.fail_turn(index, &message, cx)
            }
        }
        cx.notify();
    }

    /// Whether this thread's agent needs to download a binary before launching (a binary added from the registry
    /// that has not yet been deployed for this version; local only). Built-ins return `false` without reading the registry.
    pub(crate) fn needs_binary_deploy(&self, thread_index: usize, cx: &App) -> bool {
        let Some(agent) = self
            .threads
            .get(thread_index)
            .and_then(|thread| settings::agent_by_label(cx, &thread.agent))
        else {
            return false;
        };
        let from_registry = agent.custom().is_some_and(|custom| {
            matches!(custom.launch, acp_client::CustomLaunch::Registry { .. })
        });
        from_registry
            && agent.needs_deploy(
                self.dest_host.as_ref(),
                acp_client::registry::load_cached().as_ref(),
            )
    }

    /// When the number of prewarmed sessions that have **never been used** exceeds [`MAX_IDLE_PREWARMED_SESSIONS`],
    /// retire the oldest (do not keep agents resident for tabs that were merely viewed).
    ///
    /// Retiring only discards the send channel (`run_session` exits and the process dies when `HostProcess` drops).
    /// Resetting `session_serial` to 0 is key: it makes the pump-end cleanup ([`Self::session_ended`]) see
    /// "this is not the current session" and **not show a disconnect banner** (we folded it intentionally).
    /// The agent-side session id is kept, so the next prewarm can resume via `session/load`.
    pub(crate) fn retire_idle_prewarms(&mut self) {
        while self.prewarm_order.len() > MAX_IDLE_PREWARMED_SESSIONS {
            let oldest = self.prewarm_order.remove(0);
            let Some(index) = self.thread_index_by_id(&oldest) else {
                continue; // closed tab
            };
            let Some(thread) = self.threads.get_mut(index) else {
                continue;
            };
            // Do not retire used sessions (sent to, running, or awaiting approval).
            if thread.session_used
                || thread.running
                || thread.pending_permission.is_some()
                || thread.pending_elicitation.is_some()
            {
                continue;
            }
            thread.command_tx = None;
            thread.session_serial = 0;
            self.prewarmed.remove(&oldest); // can be prewarmed again on return
        }
    }

    /// Write the thread's ACP session id to the DB (on every `SessionStarted`). On restore after restart it
    /// is read back and becomes the key for continuing the conversation when the agent is relaunched.
    pub(crate) fn persist_session_id(&self, thread_index: usize) {
        let (Some(storage), Some(thread)) = (self.storage.as_ref(), self.threads.get(thread_index))
        else {
            return;
        };
        let Some(session_id) = thread.acp_session_id.as_deref() else {
            return;
        };
        if let Err(error) = storage.set_thread_session(&thread.id, session_id) {
            eprintln!("Failed to persist the ACP session id: {error:#}");
        }
    }

    /// Fold a turn that cannot expect a terminal event **locally** (cleanup for disconnect or forced interrupt).
    /// Clear `running`, set the "ended by interruption" latch, and discard the send channel (re-created on next send).
    pub(crate) fn abandon_turn(
        &mut self,
        thread_index: usize,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        let abandoned = if let Some(thread) = self.threads.get_mut(thread_index) {
            if !thread.running {
                return; // already folded (the terminal event arrived first, etc.)
            }
            thread.running = false;
            thread.pending_permission = None;
            thread.command_tx = None; // discard the dead send channel (restart on the next prompt)
            thread.done = Some(TurnEnd::Interrupted);
            thread.done_at = Some(std::time::Instant::now());
            thread.digest = digest_tail(message).or(thread.digest.take());
            thread
                .entries
                .push(Entry::Agent(SharedString::from(message.to_string())));
            Some((
                thread.name.clone(),
                SharedString::from(thread.id.clone()),
                thread.color,
                thread.muted,
            ))
        } else {
            None
        };
        if let Some((thread, thread_id, color, muted)) = abandoned {
            cx.emit(PanelEvent::TurnFailed {
                thread,
                thread_id,
                color,
                message: SharedString::from(message.to_string()),
                muted,
            });
        }
        self.sync_running_registry(cx);
        cx.notify();
    }
}

impl AgentPanel {
    /// Launch the resident ACP session for a thread. Run `run_session` in the background and
    /// apply received events to [`Self::on_event`] in the foreground. Returns the send handle, serial number, and
    /// usage key (determined by the launch destination and env, R08). The caller stores the key on the thread
    /// (the advertisement stock key [`Thread::stock_key`] is also stored here).
    /// If launch fails, return a reason string (built-in: "not found"; added agent: cause; connection cannot be passed).
    pub(crate) fn start_session(
        &mut self,
        thread_index: usize,
        cwd: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<(mpsc::UnboundedSender<SessionCommand>, u64, usage::UsageKey), String> {
        // Session serial number. Used by the pump-end cleanup (`session_ended`) to check whether it belongs to "the current session".
        // This keeps an old pump from involving a new session launched right after folding.
        static SESSION_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SESSION_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        // Resolve the launch command for the agent selected by the thread (Claude / Codex / …).
        let agent_label = self
            .threads
            .get(thread_index)
            .map(|thread| thread.agent.clone())
            .unwrap_or_else(|| default_agent_name(cx));
        // Track this session's delivery target by **stable id, not position**. Tab reorder/close changes indices, so
        // holding the launch-time thread_index would deliver a running session's events (especially `TurnEnded {
        // Interrupted }`) to a different tab now at that position (the cause of "interrupting one interrupts another tab").
        let thread_id = self
            .threads
            .get(thread_index)
            .map(|thread| thread.id.clone())
            .unwrap_or_default();
        let host = self.dest_host.clone();
        self.prepare_session_cwd(&cwd)?;
        // OpenCode's Chat gets its instructions from the folder's AGENTS.md. Put it in place before the session on the
        // prewarm and wake paths too (the send path writes it via `ensure_chat_dir`, `chat::write_chat_agents_md`).
        self.write_chat_agents_md(thread_index, &cwd, cx);
        // Both built-in and settings-added agents (H1) are looked up in the current settings list.
        let agent = settings::agent_by_label(cx, &agent_label)
            .ok_or_else(|| i18n::t!("agent.err_no_acp"))?;
        // Do not launch disabled agents (O16). All paths (new thread, IPC, Captain, prewarm)
        // pass through here. If all are off, report "none available"; otherwise say the pill can be used to choose another.
        if !settings::get(cx).agent_enabled(agent.id()) {
            return Err(if settings::default_agent(cx).is_none() {
                i18n::t!("agent.err_no_agent_enabled")
            } else {
                i18n::t!("agent.err_agent_turned_off", "agent" => agent.label())
            });
        }
        // Resolve launch method in the order **settings → public registry → built-in catalog**.
        // The registry only reads its cache (this is the UI thread; no network access here).
        let agent_override = agent_server_override(agent.id(), cx);
        // Connection (issue #38 H3): pass the connection chosen in settings only to agents that know how to receive it.
        // If an unpassable connection is selected, do not launch (do not silently run with our own login and bill another account).
        let connection = match settings::agent_connection_in(cx, agent.id()) {
            Some(connection) => {
                let harness = acp_client::connections::Harness::of(&agent).ok_or_else(|| {
                    i18n::t!(
                        "agent.connection_unsupported",
                        "agent" => agent.label(),
                        "connection" => &connection.name
                    )
                })?;
                harness.accepts(&connection).map_err(|refusal| {
                    i18n::t!(
                        "agent.connection_refused",
                        "connection" => &connection.name,
                        "reason" => settings::refusal_text(refusal)
                    )
                })?;
                Some((connection, harness))
            }
            None => None,
        };
        // Determine this session's usage key now from the same destination, env, and connection passed to launch (R08; even if settings
        // change later, this session's notices accumulate under the launch-time key).
        let usage_key = usage::UsageKey::with_override(
            agent_label.clone(),
            self.dest_host_label.clone(),
            agent_override.as_ref(),
        )
        .with_connection(connection.as_ref().map(|(connection, _)| connection));
        // Advertisement stock key (issue #38 H3): usage key + login fingerprint (reads local files).
        let env = agent_override
            .as_ref()
            .map(|agent_override| agent_override.env.clone())
            .unwrap_or_default();
        let login = acp_client::connections::login_fingerprint(agent.id(), &env);
        let stock_key = StockKey {
            usage: usage_key.clone(),
            login,
        };
        let registry = acp_client::registry::load_cached();
        // If a binary added from the registry is not yet deployed, download, verify, and deploy it in the background before launching
        // (H2-b; do not block the UI thread on download). While downloading, emit a one-line note in the transcript.
        let deploying = agent
            .needs_deploy(host.as_ref(), registry.as_ref())
            .then(|| {
                let version = registry
                    .as_ref()
                    .and_then(|registry| registry.agent(agent.id()))
                    .map(|entry| entry.version.clone())
                    .unwrap_or_default();
                i18n::t!("agent.deploying", "agent" => agent.label(), "version" => version)
            });
        // Resolve here (PATH lookup only, instant). If deployment is needed, download and resolve in the background task below.
        let command = if deploying.is_some() {
            None
        } else {
            // Built-in lookup never fails (`Ok(None)` = not installed). Added agents return the reason they cannot launch
            // (needs node, absent from registry, etc.) as `Err`, so show that text.
            match agent.resolve_command_on(
                host.as_ref(),
                cwd.clone(),
                agent_override.as_ref(),
                registry.as_ref(),
            ) {
                Ok(Some(command)) => Some(command),
                Ok(None) => return Err(i18n::t!("agent.err_no_acp")),
                Err(error) => return Err(launch_error_text(&error)),
            }
        };
        let no_acp = i18n::t!("agent.err_no_acp");
        // Pass the thread's preferences (sticky / previous tab's mode, model, thinking effort) at launch so they are applied
        // before the first prompt. Follow-up SetMode / SetConfig from the UI are overtaken by Prompt (they are deferred
        // mid-turn), so the first turn runs with default mode/model (the cause of "pill says Opus but response uses Fable").
        // Enabled MCP servers (settings + discoveries from other tools). **Under ACP, the agent sees none unless they are passed**.
        // Merely registering them with Codex CLI etc. does not make them usable from a mycoder thread.
        // Pass the same resolution result as the settings screen shows (so the UI and reality do not disagree).
        let mcp_servers = settings::mcp_servers(cx);
        let bypass_by_default = settings::bypass_permissions_by_default(cx);
        let preferences = self
            .threads
            .get(thread_index)
            .map(|thread| {
                // Remembered values such as Fast mode (applied after the model; values absent from advertisements are not sent).
                let mut options: Vec<(String, String)> = thread
                    .options
                    .iter()
                    .map(|(config_id, stored)| (config_id.clone(), stored.clone()))
                    .collect();
                // For a thread with no preference, if the permission default (O16) is "proceed without asking", use the "don't ask"
                // mode available in this agent's stock (on the first launch with no stock, align when advertisements arrive).
                let mut mode = Some(thread.permission_mode.to_string())
                    .filter(|mode| !mode.is_empty())
                    .or_else(|| {
                        let wanted = bypass_by_default && thread.chat.is_none();
                        let stock = self.catalog.get(&stock_key).filter(|_| wanted)?;
                        bypass_mode_among(&stock.modes).map(|mode| mode.to_string())
                    });
                // OpenCode does not advertise ACP modes. `build` / `plan` are the config option `mode`,
                // so align via config before the first prompt instead of `set_mode`.
                if thread.agent.as_ref() == "OpenCode" {
                    let chosen_mode = thread.permission_mode.to_string();
                    if !chosen_mode.is_empty() {
                        let value = chosen_mode;
                        let config_id = thread
                            .configs
                            .iter()
                            .find(|config| config.category == ConfigCategory::Mode)
                            .map(|config| config.config_id.clone())
                            .unwrap_or_else(|| "mode".to_string());
                        options.push((config_id, value.to_string()));
                    }
                    mode = None;
                }
                acp_client::SessionPreferences {
                    login_prompt: true,
                    mode,
                    model: Some(thread.model.to_string()).filter(|model| !model.is_empty()),
                    effort: Some(thread.effort.to_string()).filter(|effort| !effort.is_empty()),
                    options,
                    // Previous session id. If the agent advertises loadSession, the conversation continues.
                    resume: thread.acp_session_id.clone(),
                    mcp_servers,
                    preset: acp_client::preset::SessionPreset::default(),
                    // Receive replayed history only right after opening a past conversation on the agent side (O15).
                    replay_history: thread.replay_pending,
                    // The connection's key is loaded from the keychain, then attached in the background below.
                    connection: None,
                }
            })
            .unwrap_or_default();
        // If configured not to load claude.ai connectors, tell the agent's process so
        // (`settings.claude_ai_connectors`; Chat decides separately via `chat.connectors`, see `chat_session_preferences` below).
        let mut preferences = preferences;
        if !settings::get(cx).claude_ai_connectors {
            preferences.preset.env.insert(
                "ENABLE_CLAUDEAI_MCP_SERVERS".to_string(),
                "false".to_string(),
            );
        } else {
            // Hide disabled services and blocked tools from the model. Since this is `_meta.claudeCode`,
            // other agents do not read it. If nothing is set, no `_meta` is added.
            preferences.preset.disallowed_tools =
                settings_core::connector_disallowed_tools(&settings::get(cx).connectors);
        }
        // Chat threads build sessions differently (preset, chat permission mode, connector switches).
        let preferences = self.chat_session_preferences(thread_index, preferences, cx);
        // Seat threads override permission mode and MCP according to seat rules (FLEET §5.8).
        let preferences = self.seat_session_preferences(thread_index, preferences, cx);
        let (command_tx, prompt_rx) = mpsc::unbounded::<SessionCommand>();
        let (event_tx, mut event_rx) = mpsc::unbounded::<AgentEvent>();
        let error_tx = event_tx.clone();
        // The connection's key is in the keychain. Check its presence here **without reading its contents** (so no permission dialog)
        // — if absent, do not launch: prewarm stays silent, a send reports the reason. Read the contents in the background below
        // (so the permission dialog does not block the UI).
        let secrets = connection.is_some().then(|| settings::secret_store(cx));
        let missing_key = connection.as_ref().map(|(connection, _)| {
            i18n::t!(
                "agent.connection_refused",
                "connection" => &connection.name,
                "reason" => settings::refusal_text(acp_client::connections::Refusal::MissingKey)
            )
        });
        if let (Some((connection, _)), Some(secrets)) = (&connection, &secrets) {
            if connection.needs_key() {
                match secrets.contains(&connection.id) {
                    Ok(true) => {}
                    Ok(false) => return Err(missing_key.clone().unwrap_or_default()),
                    Err(error) => {
                        return Err(i18n::t!(
                            "agent.connection_key_unreadable",
                            "connection" => &connection.name,
                            "reason" => format!("{error:#}")
                        ))
                    }
                }
            }
        }
        self.login_fingerprints.insert(usage_key.clone(), login);
        cx.default_global::<AgentStock>()
            .logins
            .insert(usage_key.clone(), login);
        if let Some(thread) = self.threads.get_mut(thread_index) {
            thread.stock_key = Some(stock_key);
        }

        cx.background_executor()
            .spawn(async move {
                let mut preferences = preferences;
                if let (Some((connection, harness)), Some(secrets)) = (connection, secrets) {
                    let key = match secrets.get(&connection.id) {
                        Ok(key) => key,
                        Err(error) => {
                            let message = i18n::t!(
                                "agent.connection_key_unreadable",
                                "connection" => &connection.name,
                                "reason" => format!("{error:#}")
                            );
                            error_tx.unbounded_send(AgentEvent::Failed(message)).ok();
                            return;
                        }
                    };
                    match harness.launch(&connection, key.as_deref()) {
                        Ok(launch) => preferences.connection = Some(launch),
                        Err(_) => {
                            error_tx
                                .unbounded_send(AgentEvent::Failed(missing_key.unwrap_or_default()))
                                .ok();
                            return;
                        }
                    }
                }
                let command = match (command, deploying) {
                    (Some(command), _) => command,
                    (None, Some(deploying)) => {
                        error_tx.unbounded_send(AgentEvent::Notice(deploying)).ok();
                        match agent.deploy_command(cwd, registry.as_ref()) {
                            Ok((command, outcome)) => {
                                for note in deploy_notes(&outcome) {
                                    error_tx.unbounded_send(AgentEvent::Notice(note)).ok();
                                }
                                command
                            }
                            Err(error) => {
                                error_tx
                                    .unbounded_send(AgentEvent::Failed(launch_error_text(&error)))
                                    .ok();
                                return;
                            }
                        }
                    }
                    (None, None) => match agent.resolve_command_on(
                        host.as_ref(),
                        cwd,
                        agent_override.as_ref(),
                        registry.as_ref(),
                    ) {
                        Ok(Some(command)) => command,
                        // Found but absent = genuinely not installed.
                        Ok(None) => {
                            error_tx.unbounded_send(AgentEvent::Failed(no_acp)).ok();
                            return;
                        }
                        // Lookup failed, or a settings-added agent could not be launched.
                        // Report the cause instead of saying "not found".
                        Err(error) => {
                            error_tx
                                .unbounded_send(AgentEvent::Failed(launch_error_text(&error)))
                                .ok();
                            return;
                        }
                    },
                };
                if let Err(error) =
                    acp_client::run_session_on(host, command, preferences, prompt_rx, event_tx)
                        .await
                {
                    error_tx
                        .unbounded_send(AgentEvent::Failed(session_error_text(&error)))
                        .ok();
                }
            })
            .detach();

        cx.spawn(async move |panel, cx| {
            while let Some(event) = event_rx.next().await {
                // Deliver by re-deriving the **current position** from the id, not the launch-time index (reorder/close safe).
                // Discard events for a closed thread (never write to the wrong tab).
                // Deliver **only current-session** events (`session_serial` check). After switching agents or folding,
                // the old process still sends advertisements and session-started notices before dying. Delivering them would
                // overwrite the pill's model list (now Codex) with Claude's, and the old id would produce "could not resume"
                // (found on 2026-10-21 while capturing the prewarm right after selection).
                let delivered = panel.update(cx, |panel, cx| {
                    panel.deliver_session_event(&thread_id, serial, event, cx);
                });
                if delivered.is_err() {
                    return; // panel already disposed (window closed, etc.), so no cleanup needed
                }
            }
            // **Safety net**: channel closed = session ended. There are paths that end without a terminal event
            // (TurnEnded/Failed), e.g. the agent process exits normally or stdout closes, and leaving that would keep
            // `running` set forever, i.e. stuck "working" (a real M14 bug).
            // If the terminal event did arrive, `abandon_turn` sees running=false and does nothing.
            panel
                .update(cx, |panel, cx| panel.session_ended(&thread_id, serial, cx))
                .ok();
        })
        .detach();

        Ok((command_tx, serial, usage_key))
    }

    /// Deliver a notice for session `serial` **only while that thread still uses the same session**.
    ///
    /// Even after switching agents or retiring a prewarm, the old process sends notices before it dies.
    /// Delivering them would overwrite the current thread with the old agent's advertisements (model list) and conversation id, and the old process's
    /// "exited immediately after launch" would close the current turn as a failure (2026-11-02: a thread switched from Claude to Codex
    /// kept Claude's id and model "opus", and the send failed with "exit code 0"). Discard notices for closed threads.
    pub(crate) fn deliver_session_event(
        &mut self,
        thread_id: &str,
        serial: u64,
        event: AgentEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.thread_index_by_id(thread_id) else {
            return;
        };
        if self
            .threads
            .get(index)
            .is_some_and(|thread| thread.session_serial == serial)
        {
            self.on_event(index, event, cx);
        }
    }
}
