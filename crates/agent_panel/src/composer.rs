use super::*;

impl AgentPanel {
    /// Action handler (⌘Enter). Actual work is in [`Self::submit`].
    pub(crate) fn on_submit(
        &mut self,
        _: &SubmitPrompt,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit(cx);
    }

    /// ⌘W: close the active thread (same as the × button; keep the last tab).
    pub(crate) fn on_close_thread(
        &mut self,
        _: &CloseActiveThread,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_thread(self.active, cx);
    }

    /// Put `text` into the composer without sending it (quoted context, inbox prompts). The
    /// composer's change observer keeps `thread.draft` in sync; the caller focuses the composer.
    pub fn prefill_composer(&mut self, text: &str, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.insert_text(text, cx));
    }

    /// Push the composer's content to the active thread and send a prompt to the **resident ACP session** (ignore if empty).
    /// Responses from `run_session` are applied to the transcript **incrementally** via [`Self::on_event`] (streaming).
    ///
    /// A body starting with `!` runs as a shell command and is not sent to the agent (`shell.rs`, #37).
    /// **`!` is interpreted only here (when a human sends from the composer)** — other entry points (phone, `mycodercli`/MCP,
    /// Captain, Fleet notes, queue, steer) go through `send_prompt_*` and deliver `!` as literal text.
    /// Run it immediately even while the agent is generating (queueing would send it as text later).
    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).plain_text();
        if let Some(command) = shell::shell_command_input(&text) {
            self.run_shell_command(self.active, command, cx);
            return;
        }
        let prompt = text.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        if let Some(thread) = self.threads.get(self.active) {
            cx.emit(PanelEvent::HumanSend {
                thread: thread.name.clone(),
                text: prompt.clone(),
            });
        }
        self.composer.update(cx, |composer, cx| composer.clear(cx));
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.draft.clear();
        }
        // While Working/Blocked, queue instead of sending immediately; auto-flush from the head when the turn ends.
        // To interrupt and send now, use "Now" (steer) next to the destination chip (bypasses the queue).
        let running = self
            .threads
            .get(self.active)
            .is_some_and(|thread| thread.running);
        if running {
            if let Some(thread) = self.threads.get_mut(self.active) {
                thread.queued_prompts.push(prompt);
            }
            cx.notify();
            return;
        }
        self.send_prompt_text(prompt, cx);
    }

    /// Flush the active thread's queue (called on thread switch).
    pub(crate) fn flush_queued_prompt(&mut self, cx: &mut Context<Self>) {
        self.flush_queued_prompt_at(self.active, cx);
    }

    /// If prompts are queued, send the first (called on turn completion or thread switch).
    /// Flush **only when that thread is idle**. The send targets the specified thread, so do not switch the displayed tab
    /// (externally queued prompts, e.g. change-review notes, are delivered on turn completion even in a background tab).
    ///
    /// Do not flush while stopped due to expired auth (sending before re-login just repeats the same failure).
    /// After reconnecting and re-sending the latest instruction, the queue flushes on that turn's completion.
    pub(crate) fn flush_queued_prompt_at(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let next = self.threads.get_mut(thread_index).and_then(|thread| {
            // Do not flush while awaiting a steering response: if not accepted, that line returns to the head,
            // and is sent first as the next turn (preserving order).
            if thread.running
                || thread.auth_required
                || thread.steering.is_some()
                || thread.queued_prompts.is_empty()
            {
                None
            } else {
                Some(thread.queued_prompts.remove(0))
            }
        });
        if let Some(prompt) = next {
            self.send_prompt_entry(thread_index, prompt, None, cx);
        }
    }

    /// Send a queued line now (row's "Now", UI-SPEC §6 queued prompts). Send immediately when idle; while working,
    /// steer **without stopping the turn** if the agent advertises steering ([`Thread::steerable`])
    /// ([`Self::steer_queued_prompt`], does not discard in-progress tool work). For agents without that advertisement and for slash commands
    /// (which only work at the start of a turn), **interrupt the current turn first** and send as the head — ACP defers prompts
    /// received during generation (so they cannot cut in, and the UI would remain "running"),
    /// so we cancel first and reliably send as a new turn. Cannot be pressed while awaiting a steering response (one at a time).
    pub(crate) fn send_queued_now(&mut self, queue_index: usize, cx: &mut Context<Self>) {
        let thread_index = self.active;
        let Some(thread) = self.threads.get(thread_index) else {
            return;
        };
        if queue_index >= thread.queued_prompts.len() || thread.steering.is_some() {
            return;
        }
        if !thread.running {
            // Idle: send immediately.
            if let Some(prompt) = self
                .threads
                .get_mut(thread_index)
                .map(|thread| thread.queued_prompts.remove(queue_index))
            {
                self.send_prompt_text(prompt, cx);
            }
            return;
        }
        if thread.steerable && !is_slash_command(&thread.queued_prompts[queue_index]) {
            self.steer_queued_prompt(thread_index, queue_index, cx);
            return;
        }
        // Move the target to the head and interrupt the current turn. On interrupt completion (TurnEnded), `flush_queued_prompt`
        // sends the head, i.e. this prompt, as a new turn (and sets `running` correctly).
        if let Some(thread) = self.threads.get_mut(thread_index) {
            let prompt = thread.queued_prompts.remove(queue_index);
            thread.queued_prompts.insert(0, prompt);
        }
        self.cancel_turn(thread_index, cx);
    }

    /// Steer a queued line into the running turn (`_session/steering`, ARCHITECTURE §7.6). Compose the contents
    /// like a normal send (attachments, thread preamble, `!` result). The line stays in
    /// [`Thread::steering`] until the response arrives (the card shows `Steering…` at the top). If the send channel is dead, restore the line and
    /// fall back to interrupt (`cancel_turn` folds locally).
    pub(crate) fn steer_queued_prompt(
        &mut self,
        thread_index: usize,
        queue_index: usize,
        cx: &mut Context<Self>,
    ) {
        // id matched against the result (`AgentEvent::Steered`). Do not reuse it across the panel,
        // so an old session's echo cannot be mistaken for this one.
        static NEXT_STEER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let Some(prompt) = self
            .threads
            .get_mut(thread_index)
            .filter(|thread| queue_index < thread.queued_prompts.len())
            .map(|thread| thread.queued_prompts.remove(queue_index))
        else {
            return;
        };
        let ComposedPrompt {
            text,
            images,
            image_paths,
            shell_delivered,
            handoff,
        } = self.compose_prompt(thread_index, &prompt, None);
        let id = NEXT_STEER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let sent = self
            .threads
            .get(thread_index)
            .and_then(|thread| thread.command_tx.as_ref())
            .is_some_and(|command_tx| {
                command_tx
                    .unbounded_send(SessionCommand::Steer { id, text, images })
                    .is_ok()
            });
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        if !sent {
            thread.queued_prompts.insert(0, prompt);
            self.cancel_turn(thread_index, cx);
            return;
        }
        thread.steering = Some(PendingSteer {
            id,
            prompt,
            image_paths,
            shell_delivered,
            handoff,
        });
        cx.notify();
    }

    /// Steering result (`AgentEvent::Steered`). If accepted (`Injected` / `StartedTurn`), show it as a human utterance
    /// at **the transcript tail at that moment** and mark attachments etc. as handed off (UI-SPEC §6 queued prompts).
    /// If not accepted, return the line to the head of the queue: if there is no turn left (`TurnOver`), send it as the next turn
    /// (if generating, leave it to the end-of-turn flush); if refused (`Refused`), emit a one-line reason
    /// and fall back to "interrupt → re-send".
    pub(crate) fn on_steered(
        &mut self,
        thread_index: usize,
        id: u64,
        outcome: SteerOutcome,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        // An id different from the awaited steering is an echo from the pre-relaunch session (its line was already returned to the queue).
        let Some(steer) = thread.steering.take_if(|steer| steer.id == id) else {
            return;
        };
        let running = thread.running;
        match outcome {
            SteerOutcome::Injected | SteerOutcome::StartedTurn => {
                // The previous body stops growing here (subsequent chunks become a new body below the steering).
                // The last measurement was from the previous frame, so force a re-measure.
                let previous_tail = thread.entries.len().checked_sub(1);
                thread.entries.push(Entry::User(user_entry_text(
                    &steer.prompt,
                    &steer.image_paths,
                )));
                thread
                    .context
                    .retain(|path| !steer.image_paths.contains(path));
                if let Some(delivered) = &steer.shell_delivered {
                    shell::mark_shell_runs_delivered(&mut thread.entries, delivered);
                }
                if steer.handoff {
                    thread.handoff_preamble = None;
                }
                let now = now_unix_ms();
                thread.last_input_at_ms = Some(now);
                thread.last_active_at_ms = now;
                thread.last_prompt = Some(SharedString::from(steer.prompt));
                if let Some(previous_tail) = previous_tail.filter(|_| thread_index == active) {
                    self.transcript_list
                        .remeasure_items(previous_tail..previous_tail + 1);
                }
                // A steering accepted after the turn (the end-of-turn flush was waiting) is flushed here.
                // Do not flush during a turn Codex started itself (`StartedTurn`),
                // a known edge case in ARCHITECTURE §7.6.
                if !running && outcome == SteerOutcome::Injected {
                    self.flush_queued_prompt_at(thread_index, cx);
                }
            }
            SteerOutcome::TurnOver => {
                thread.queued_prompts.insert(0, steer.prompt);
                if !running {
                    self.flush_queued_prompt_at(thread_index, cx);
                }
            }
            SteerOutcome::Refused(reason) => {
                thread.queued_prompts.insert(0, steer.prompt);
                thread
                    .entries
                    .push(Entry::Agent(SharedString::from(i18n::t!(
                        "agent.steer_refused",
                        "reason" => reason
                    ))));
                if running {
                    self.cancel_turn(thread_index, cx);
                } else {
                    self.flush_queued_prompt_at(thread_index, cx);
                }
            }
        }
        cx.notify();
    }

    /// For screenshots (`MYCODER_QUEUE_PROBE`): mark the active thread as working and queue prompts. No agent is
    /// launched (no send channel). `injected` passes the steering result through the real path ([`Self::on_steered`]).
    #[cfg(debug_assertions)]
    pub(crate) fn seed_queue_probe(&mut self, mode: &str, cx: &mut Context<Self>) {
        let active = self.active;
        let Some(thread) = self.threads.get_mut(active) else {
            return;
        };
        thread.entries.push(Entry::User(
            "Fix login form validation and add tests".into(),
        ));
        thread.entries.push(build_step_entry(ToolCallInfo {
            id: "queue-probe-test".to_string(),
            title: Some("cargo test -p auth".to_string()),
            kind: Some(acp_client::ToolCallKind::Execute),
            locations: Vec::new(),
            diffs: Vec::new(),
            output: None,
            completed: None,
            parent: None,
        }));
        thread.entries.push(Entry::Agent(
            "Running tests. The failure is how `validate_email` handles an empty string.".into(),
        ));
        thread.running = true;
        thread.turn_started_at = Some(std::time::Instant::now());
        thread.steerable = mode != "interrupt";
        thread.queued_prompts = vec![
            "Also translate the error messages to Japanese".to_string(),
            "/compact".to_string(),
        ];
        if matches!(mode, "steering" | "injected") {
            thread.steering = Some(PendingSteer {
                id: 0,
                prompt: "On second thought, fix the README instructions too".to_string(),
                image_paths: Vec::new(),
                shell_delivered: None,
                handoff: false,
            });
        }
        if mode == "injected" {
            self.on_steered(active, 0, SteerOutcome::Injected, cx);
            self.on_event(
                active,
                AgentEvent::AgentChunk(
                    "Understood. Once tests pass, I will fix the README instructions too.".into(),
                ),
                cx,
            );
        }
        self.reset_transcript_list(true);
        cx.notify();
    }

    /// Cancel a queued prompt (via the ✕ next to the destination chip).
    pub(crate) fn remove_queued_prompt(&mut self, queue_index: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            if queue_index < thread.queued_prompts.len() {
                thread.queued_prompts.remove(queue_index);
                cx.notify();
            }
        }
    }

    /// Re-read `/` completion state from the composer body (on every composer notify, O2).
    /// Also re-read whether the body is a `!` command (shell mode, #37) for the hint below the composer.
    pub(crate) fn refresh_slash_state(&mut self, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx);
        let first_line = composer.first_line_text();
        // Copy the full text only when it starts with `!` (do not copy the body on every blinking notify).
        let shell_input = first_line.starts_with('!')
            && shell::shell_command_input(&composer.plain_text()).is_some();
        let single_line = composer.buffer().len_bytes() == first_line.len();
        let input = slash_input(&first_line, single_line, composer.has_marked_text());
        // Use syn-mac for the caret in shell mode (restore it even if a tab switch repaints with the thread color).
        let accent = if shell_input {
            self.theme.syntax.macro_
        } else {
            self.active_color()
        };
        if composer.accent() != accent {
            self.composer
                .update(cx, |composer, cx| composer.set_accent(accent, cx));
        }
        if shell_input != self.shell_input {
            self.shell_input = shell_input;
            cx.notify();
        }
        if input == self.slash.input {
            return;
        }
        if input == SlashInput::Inactive {
            self.slash.dismissed = false; // the leading `/` is gone, so typing `/` again reopens it
        } else if self.slash.input == SlashInput::Inactive {
            // Started typing `/`: reload recipes if stale so newly added ones appear too (O16).
            self.refresh_recipes_if_stale(cx);
        }
        self.slash.selected = 0;
        self.slash.input = input;
        cx.notify();
    }

    /// Candidates for the active thread's `/` completion. Use stock from the same agent if not yet received
    /// (except Chat, where folders and lists differ per chat; stock may also come from another
    /// panel's session via the shared [`AgentStock`]). Append recipes (O16) at the end.
    pub(crate) fn slash_commands(&self, cx: &App) -> Vec<acp_client::SlashCommand> {
        let Some(thread) = self.threads.get(self.active) else {
            return Vec::new();
        };
        let agent_commands: Vec<acp_client::SlashCommand> =
            if !thread.commands.is_empty() || self.chat_mode {
                thread.commands.clone()
            } else {
                self.harness_commands(&thread.agent, cx)
            };
        agent_commands
            .into_iter()
            .chain(self.recipe_commands())
            .collect()
    }

    /// This panel's slash-command stock for an agent, falling back to what another panel's session
    /// received (a fresh tab/project should not wait for its own session to offer `/` commands).
    pub(crate) fn harness_commands(
        &self,
        agent: &SharedString,
        cx: &App,
    ) -> Vec<acp_client::SlashCommand> {
        if let Some(stock) = self.harness_stock.get(agent) {
            return stock.commands.clone();
        }
        cx.try_global::<AgentStock>()
            .and_then(|stock| stock.harness.get(agent))
            .map(|stock| stock.commands.clone())
            .unwrap_or_default()
    }

    /// Candidates currently shown for `/` completion (indices into [`Self::slash_commands`], in display order). Empty when hidden
    /// (no command name typed, dismissed with Esc, or no matches).
    pub(crate) fn slash_popup_items(&self, cx: &App) -> Vec<usize> {
        let SlashInput::Query(query) = &self.slash.input else {
            return Vec::new();
        };
        if self.slash.dismissed {
            return Vec::new();
        }
        slash_matches(&self.slash_commands(cx), query)
    }

    /// ↑↓ / Enter, Tab / Esc while `/` completion is open. Intercepts the composer's Editor actions (MoveUp /
    /// MoveDown / Newline / TabIndent / Cancel). When closed or during IME composition, it does nothing and lets
    /// the actions flow to the composer (so the Enter that confirms IME composition is not stolen).
    pub(crate) fn on_slash_key(&mut self, key: CompletionKey, cx: &mut Context<Self>) {
        if self.composer.read(cx).has_marked_text() {
            return;
        }
        let items = self.slash_popup_items(cx);
        if items.is_empty() {
            return;
        }
        cx.stop_propagation();
        let selected = self.slash.selected.min(items.len() - 1);
        match key {
            CompletionKey::Up => self.slash.selected = (selected + items.len() - 1) % items.len(),
            CompletionKey::Down => self.slash.selected = (selected + 1) % items.len(),
            CompletionKey::Accept => self.accept_slash_command(items[selected], cx),
            CompletionKey::Dismiss => self.slash.dismissed = true,
        }
        cx.notify();
    }

    /// ↑↓ / Enter, Tab / Esc while completion is open. Check `@` first (during `/review @src`,
    /// `/` completion is closed, so the two are never open at once).
    pub(crate) fn on_completion_key(&mut self, key: CompletionKey, cx: &mut Context<Self>) {
        if !self.on_mention_key(key, cx) {
            self.on_slash_key(key, cx);
        }
    }

    /// Re-read `@` completion state from composer body and caret (on every composer notify).
    pub(crate) fn refresh_mention_state(&mut self, cx: &mut Context<Self>) {
        let word = {
            let composer = self.composer.read(cx);
            // An @word does not span newlines. Even in a long draft, read only the current line,
            // and do not copy the whole text from the start on every keystroke or caret blink.
            let buffer = composer.buffer();
            let head = buffer
                .selections()
                .first()
                .map_or(0, |selection| selection.head);
            let snapshot = buffer.snapshot();
            let point = snapshot.byte_to_point(head);
            let line = snapshot.line_text(point.row);
            let column = point.column.min(line.len());
            mention_query_at(&line[..column], &line[column..])
                .map(|(start, query)| (head - point.column + start, query))
        };
        if word == self.mention.word {
            return;
        }
        // Once we move away from an `@` dismissed with Esc (deleted it or moved to another word), reopen on the next `@`.
        if word.as_ref().map(|(start, _)| *start) != self.mention.dismissed_at {
            self.mention.dismissed_at = None;
        }
        self.mention.candidates = word
            .as_ref()
            .map(|(_, query)| file_candidates(&self.context_files, query, MENTION_POPUP_ROWS))
            .unwrap_or_default();
        self.mention.word = word;
        self.mention.selected = 0;
        cx.notify();
    }

    /// Keys while `@` completion is open. Returns false when closed or composing (so keys flow to `/` completion and composer).
    pub(crate) fn on_mention_key(&mut self, key: CompletionKey, cx: &mut Context<Self>) -> bool {
        if !self.mention.open() || self.composer.read(cx).has_marked_text() {
            return false;
        }
        cx.stop_propagation();
        let count = self.mention.candidates.len();
        let selected = self.mention.selected.min(count - 1);
        match key {
            CompletionKey::Up => self.mention.selected = (selected + count - 1) % count,
            CompletionKey::Down => self.mention.selected = (selected + 1) % count,
            CompletionKey::Accept => self.accept_mention(selected, cx),
            CompletionKey::Dismiss => {
                self.mention.dismissed_at = self.mention.word.as_ref().map(|(start, _)| *start)
            }
        }
        cx.notify();
        true
    }

    /// Replace `@word` with candidate `index` (puts `@path ` in the body, a reference attached to just this one message).
    /// ＋context chips stay attached to every send until removed).
    pub(crate) fn accept_mention(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some((start, _)), Some(path)) = (
            self.mention.word.clone(),
            self.mention.candidates.get(index).cloned(),
        ) else {
            return;
        };
        let before = self.composer.read(cx).text_before_caret(usize::MAX);
        let Some(prefix) = before.get(..start) else {
            return;
        };
        let insertion = mention_insertion(prefix.chars().next_back(), &path);
        let caret = before.len();
        // Replace in one edit so ⌘Z restores the typed `@word`.
        self.composer.update(cx, |composer, cx| {
            composer.replace_ranges(&[start..caret], &insertion, cx)
        });
        self.mention.selected = 0;
    }

    /// Insert a candidate into the composer (replaces with `/name `, caret at the end so the argument can be typed).
    pub(crate) fn accept_slash_command(&mut self, command_index: usize, cx: &mut Context<Self>) {
        let Some(name) = self
            .slash_commands(cx)
            .get(command_index)
            .map(|command| command.name.clone())
        else {
            return;
        };
        // Recipes (O16) insert their body verbatim (no send; the human reviews and presses ⌘⏎).
        let text = self
            .recipe_body(&name)
            .unwrap_or_else(|| slash_insertion(&name));
        // Replace in one edit so ⌘Z restores the typed `/co`.
        self.composer
            .update(cx, |composer, cx| composer.replace_all_text(&text, cx));
        self.slash.selected = 0;
    }

    /// Ask the agent to compact context (`/compact`) (send the Claude Code slash command as a turn).
    /// While working, append to the end of the queue and send after the turn ends (same as composer send, no duplicates).
    /// Called from the button next to the token meter.
    pub(crate) fn compact_context(&mut self, cx: &mut Context<Self>) {
        let queued = {
            let Some(thread) = self.threads.get_mut(self.active) else {
                return;
            };
            if !thread.can_compact() {
                return;
            }
            if !thread.running {
                false
            } else {
                if !thread
                    .queued_prompts
                    .iter()
                    .any(|prompt| prompt == "/compact")
                {
                    thread.queued_prompts.push("/compact".to_string());
                }
                true
            }
        };
        if queued {
            cx.notify();
            return;
        }
        self.send_prompt_text("/compact".to_string(), cx);
    }

    /// Find a thread's position by name (does not create or activate).
    pub fn thread_index_named(&self, name: &str) -> Option<usize> {
        self.threads
            .iter()
            .position(|thread| thread.name.as_ref() == name)
    }

    /// Thread preamble (Captain's role, status table, etc.). Attached to both human utterances and mycoder notices every time
    /// (not to slash commands) but not shown in the transcript. In the sent text it is wrapped in `<mycoder-context>`
    /// (so it can be stripped from replayed conversations, `auto_prompt.rs`).
    pub fn set_prompt_context(&mut self, thread: usize, context: String) {
        if let Some(thread) = self.threads.get(thread) {
            self.prompt_context.insert(thread.id.clone(), context);
        }
    }

    /// Push prompt text to the active thread and send it to the resident ACP session (independent of the composer).
    /// Also used by the automatic dev probe (`MYCODER_ACP_PROBE`).
    pub fn send_prompt_text(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.send_prompt_entry(self.active, prompt, None, cx);
    }

    /// Send to a specified thread **as a human utterance** without switching the displayed tab (e.g. change-review notes).
    /// Like a composer send ([`Self::submit`]), emits `HumanSend` and leaves a User entry in the transcript.
    /// If working/blocked, queue it on that thread and flush on turn completion.
    /// Returns `false` if the thread does not exist.
    pub fn send_user_prompt_to(
        &mut self,
        thread_index: usize,
        prompt: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return false;
        };
        cx.emit(PanelEvent::HumanSend {
            thread: thread.name.clone(),
            text: prompt.clone(),
        });
        if thread.running {
            thread.queued_prompts.push(prompt);
            cx.notify();
            return true;
        }
        self.send_prompt_entry(thread_index, prompt, None, cx);
        true
    }

    /// Compose the contents of one send (same for a normal send and a steering from the queue). `auto` = a mycoder
    /// notice ([`Self::send_auto_prompt_to`]); `None` = a human utterance.
    pub(crate) fn compose_prompt(
        &self,
        thread_index: usize,
        prompt: &str,
        auto: Option<&auto_prompt::AutoPrompt>,
    ) -> ComposedPrompt {
        // Slash commands (`/clear`, `/compact`, etc.) are sent with **one body block only**. Agents differ
        // in which block they read the command (Claude the last, Codex the first), so adding even one attachment or image
        // breaks it for one of them (see `acp_client::prompt_blocks`). Do not attach the thread's
        // context (Captain's role, status table), `@path` attachments, or images. Keep attachments in place =
        // they attach to the next normal send (the "send every turn" design stays). mycoder notices start with a marker,
        // so they are not treated as commands.
        let is_slash_command = auto.is_none() && is_slash_command(prompt);
        let thread = self.threads.get(thread_index).filter(|_| !is_slash_command);
        // **Images** among attachments are sent by content as ACP image blocks (pasted screenshots and
        // dropped images). Unreadable or oversized ones remain path attachments.
        let (images, image_paths) = thread
            .map(|thread| load_prompt_images(&thread.context, self.dest_cwd.as_deref()))
            .unwrap_or_default();
        // Other attachments are prepended to the prompt as `@path` (the display shows the plain prompt).
        let mut context_prefix: String = thread
            .map(|thread| {
                thread
                    .context
                    .iter()
                    .filter(|path| !image_paths.contains(path))
                    .map(|path| format!("{}\n", mention_token(path)))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(context) = thread.and_then(|thread| self.prompt_context.get(thread.id.as_str()))
        {
            context_prefix.push_str(&auto_prompt::wrap_prompt_context(context));
        }
        // The result of a command run by the human via `!` (#37) is attached once to the next normal send (just before the body).
        // As context belonging to this conversation, it is attached to sends from non-composer entry points (queue, Captain ledger, etc.) too.
        // Not attached to slash commands (one-block promise; kept until the next normal send).
        let shell_attachment =
            thread.and_then(|thread| shell::pending_shell_attachment(&thread.entries));
        if let Some((block, _)) = &shell_attachment {
            context_prefix.push_str(block);
        }
        // The "continue in a new session" preamble (O15) is prepended once to the next normal send
        // (the display shows the human's body as-is). Discarded once sent.
        let handoff = thread.and_then(|thread| thread.handoff_preamble.as_deref());
        if let Some(preamble) = handoff {
            context_prefix.insert_str(0, &format!("{preamble}\n\n"));
        }
        // mycoder notices are sent wrapped in a marker (distinguishable from human utterances even in replayed conversations, `auto_prompt.rs`).
        let body = auto
            .map(auto_prompt::AutoPrompt::wire)
            .unwrap_or_else(|| prompt.to_string());
        let text = if context_prefix.is_empty() {
            body
        } else {
            format!("{context_prefix}\n{body}")
        };
        ComposedPrompt {
            text,
            images,
            image_paths,
            shell_delivered: shell_attachment.map(|(_, delivered)| delivered),
            handoff: handoff.is_some(),
        }
    }

    /// `auto_source` = source of a mycoder notice ([`Self::send_auto_prompt_to`]); `None` = human utterance.
    pub(crate) fn send_prompt_entry(
        &mut self,
        thread_index: usize,
        prompt: String,
        auto_source: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let auto = auto_source.map(|source| auto_prompt::AutoPrompt::now(source, prompt.clone()));
        let ComposedPrompt {
            text: full_prompt,
            images,
            image_paths,
            shell_delivered,
            handoff,
        } = self.compose_prompt(thread_index, &prompt, auto.as_ref());
        if let Some(thread) = self.threads.get_mut(thread_index) {
            let human = auto.is_none();
            thread.entries.push(match auto {
                Some(auto) => Entry::AutoPrompt(auto),
                None => Entry::User(user_entry_text(&prompt, &image_paths)),
            });
            // Attach images **only to this one message** (unlike path attachments, re-sending them every turn is heavy).
            thread.context.retain(|path| !image_paths.contains(path));
            thread.running = true;
            thread.auth_required = false; // send = reconnect (send to the same session; the adapter resumes it)
            thread.done = None; // new turn: clear the previous "completed, unconfirmed" latch
            thread.tier2 = None; // the ✳ summary belongs to the previous turn, so stale in a new one (P4)
            thread.turn_started_at = Some(std::time::Instant::now()); // starting point for elapsed seconds
            thread.last_active_at_ms = now_unix_ms();
            // "last input time" (M14) and "what was asked" are determined only by human utterances (a mycoder notice is
            // not something the human asked). For "what was asked", keep the **human-written text, not the verbatim text sent to the agent**
            // (no `@path` context prefix: the sidebar should show only the user's own words).
            if human {
                thread.last_input_at_ms = Some(now_unix_ms());
                thread.last_prompt = Some(SharedString::from(prompt.clone()));
            }
            thread.session_used = true; // no longer eligible for prewarm retirement
        }
        self.sync_running_registry(cx); // immediately reflect "running" in the ⌘O dashboard (M12-12)
        cx.notify();

        // The destination cwd is needed. Chat uses a **per-chat folder**, not the project, and the name is decided on the first send
        // (`docs/CHAT.md` §2.3). Persist once now so it appears in the list immediately.
        let cwd = if self.chat_mode {
            match self.ensure_chat_dir(thread_index, &prompt, cx) {
                Ok(dir) => {
                    self.persist_thread(thread_index);
                    self.refresh_chat_rows(cx);
                    dir
                }
                Err(message) => {
                    self.fail_turn(thread_index, &message, cx);
                    return;
                }
            }
        } else {
            let Some(cwd) = self.dest_cwd.clone() else {
                self.fail_turn(thread_index, &i18n::t!("agent.err_no_project"), cx);
                return;
            };
            cwd
        };
        if let Some(thread) = self.threads.get(thread_index) {
            cx.emit(PanelEvent::TurnStarted {
                thread: thread.name.clone(),
                color: thread.color,
            });
        }
        // A session created before/after attaching a seat keeps the old mode/MCP. Relaunch to apply the seat rules
        // (the conversation continues via `session/load`, FLEET §5.8-6).
        if let Some(thread) = self.threads.get_mut(thread_index) {
            if thread.command_tx.is_some() && thread.seat.is_some() != thread.session_seated {
                thread.command_tx = None;
                thread.session_serial = 0;
            }
        }
        // If no session is running, start lazily (launch a process only the first time; later it is resident and context continues).
        let has_session = self
            .threads
            .get(thread_index)
            .is_some_and(|thread| thread.command_tx.is_some());
        if !has_session {
            match self.start_session(thread_index, cwd, cx) {
                Ok((command_tx, serial, usage_key)) => {
                    if let Some(thread) = self.threads.get_mut(thread_index) {
                        thread.command_tx = Some(command_tx);
                        thread.session_serial = serial;
                        thread.usage_key = Some(usage_key);
                        thread.session_lost = false;
                        thread.session_seated = thread.seat.is_some();
                        // Login methods are per-agent (after switching, do not show the previous ones; opening re-fetches them).
                        thread.auth_choices.clear();
                        thread.auth_login = None;
                        thread.auth_detail = None;
                        thread.auth_resend = false;
                    }
                }
                Err(message) => {
                    super::session::report_launch_failure("send", self, thread_index, &message);
                    self.fail_turn(thread_index, &message, cx);
                    return;
                }
            }
        }
        // Send the prompt. If the send channel is dead, fold the session and report.
        let alive = self
            .threads
            .get(thread_index)
            .and_then(|thread| thread.command_tx.as_ref())
            .map(|command_tx| {
                let command = if images.is_empty() {
                    SessionCommand::Prompt(full_prompt)
                } else {
                    SessionCommand::PromptWithImages {
                        text: full_prompt,
                        images,
                    }
                };
                command_tx.unbounded_send(command).is_ok()
            })
            .unwrap_or(false);
        if !alive {
            if let Some(thread) = self.threads.get_mut(thread_index) {
                thread.command_tx = None;
            }
            self.fail_turn(thread_index, &i18n::t!("agent.err_session_lost"), cx);
        } else if let Some(thread) = self.threads.get_mut(thread_index) {
            if handoff {
                thread.handoff_preamble = None;
            }
            // The attached shell result is now handed off (not attached to the next send).
            if let Some(delivered) = &shell_delivered {
                shell::mark_shell_runs_delivered(&mut thread.entries, delivered);
            }
        }
    }

    /// Derive the current position (index) from a thread's **stable id**. Tabs change index via drag reorder ([`Self::move_thread`])
    /// and close ([`Self::remove_thread`]), so long-lived async callbacks (the session event pump, artifact write-back)
    /// must not hold the launch-time index but **re-derive it here every time**.
    /// A closed thread yields `None` and the event is discarded (no misdelivery to another tab).
    pub(crate) fn thread_index_by_id(&self, id: &str) -> Option<usize> {
        self.threads.iter().position(|thread| thread.id == id)
    }

    /// Where this thread's agent runs: the chat folder for Chat, otherwise the destination project.
    pub(crate) fn session_cwd(&self, thread_index: usize) -> Option<PathBuf> {
        if self.chat_mode {
            return self
                .threads
                .get(thread_index)
                .and_then(|thread| thread.chat.as_ref())
                .and_then(|chat| chat.dir.clone());
        }
        self.dest_cwd.clone()
    }

    /// Prepare the working directory just before launch. A chat folder is cleaned up when the agent stops if empty
    /// (`tidy_chat_dir`), so recreate it at **the same path**. The send path already recreated it via `ensure_chat_dir`,
    /// but the wake-on-typing, prewarm, and resume paths skipped this, spawning with a missing cwd and getting ENOENT,
    /// which looked like "node not found" (2026-11-12). Chat paths are first checked against the
    /// project/worktree guard (`check_chat_location`).
    pub(crate) fn prepare_session_cwd(&self, cwd: &Path) -> Result<(), String> {
        if !self.chat_mode {
            return Ok(());
        }
        self.check_chat_location(cwd)?;
        chat_core::folder::ensure(cwd)
            .map_err(|error| i18n::t!("chat.err_folder", "message" => &error.to_string()))
    }
}
