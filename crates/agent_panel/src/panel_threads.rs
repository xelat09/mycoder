use super::*;

impl AgentPanel {
    pub(crate) fn switch_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.threads.len() || index == self.active {
            return;
        }
        self.save_active_draft(cx);
        self.renaming = None; // discard an in-progress rename when switching tabs
        self.active = index;
        self.reset_transcript_list(true); // show the tail (latest) of the switched-to thread
        self.refresh_transcript_search(cx); // opened a different conversation, so recount matches
        let color = self.active_color();
        let draft = self.threads[index].draft.clone();
        self.composer.update(cx, |composer, cx| {
            composer.set_plain_text(&draft, cx);
            composer.set_accent(color, cx);
        });
        // If the switched-to thread is idle with queued prompts, flush them (consume queues of threads that finished in the background).
        self.flush_queued_prompt(cx);
        // Prewarm the viewed tab's session first (do not leave pills empty).
        self.schedule_prewarm(cx);
        cx.notify();
    }

    /// Close a thread tab (× button / ⌘W). **Even the last tab can be closed** (empty state: start again with ＋).
    /// Fold the ACP session (`command_tx`) but stash the whole conversation history in closed_threads for ⌘⇧T restore.
    pub(crate) fn remove_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.threads.len() {
            return;
        }
        // Closing removes it from the list. Unless the ledger (threads.archived) is also cleared, the next startup restore
        // (`load_threads` opens all rows with archived = 0) would bring back the tab we meant to close.
        // × and ⌘W only passed through here and never went via `close_thread` (2026-09-11).
        let queue = self.persist_queue.clone();
        if let (Some(storage), Some(thread)) = (self.storage.clone(), self.threads.get(index)) {
            let thread_id = thread.id.clone();
            if let Some(queue) = &queue {
                queue.send(persist::PersistJob::Archive {
                    thread_id,
                    archived: true,
                });
            } else if let Err(error) = storage.archive_thread(&thread_id) {
                eprintln!(
                    "Failed to archive the thread (it will reappear next startup): {error:#}"
                );
            }
        }
        self.save_active_draft(cx);
        let mut closed = self.threads.remove(index);
        closed.command_tx = None; // fold the session (re-created on the next send after restore)
        closed.running = false;
        closed.turn_started_at = None;
        closed.pending_permission = None;
        // A question waiting on a closed thread is cancelled; its transcript row keeps the outcome
        // (restoring the thread later shows "cancelled", not a question that still waits).
        closed.settle_question(QuestionOutcome::Cancelled);
        closed.session_serial = 0;
        // Also stop any `!` command (do not keep it running behind a closed tab).
        self.stop_shell_runs_of(&mut closed, cx);
        self.closed_threads.push(ClosedThread::new(closed));
        self.release_transcript_caches();
        self.sync_running_registry(cx);
        self.reset_transcript_list(true);
        // Clamp active into range. If empty, set to 0 (rendering shows the empty state when get(active)=None).
        if self.threads.is_empty() {
            self.active = 0;
        } else if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            self.active = self.active.min(self.threads.len() - 1);
        }
        let color = self.active_color();
        let draft = self
            .threads
            .get(self.active)
            .map(|thread| thread.draft.clone())
            .unwrap_or_default();
        self.composer.update(cx, |composer, cx| {
            composer.set_plain_text(&draft, cx);
            composer.set_accent(color, cx);
        });
        cx.notify();
    }

    /// Close the thread at the given index (archive and remove from the list). Shared by the formation cell's × / herd row delete /
    /// and ⌘W. The ledger row remains and is pushed to `closed_threads`, so ⌘⇧T can restore it (M12-1).
    /// There is one close path ([`Self::remove_thread`]) so behavior matches the tab's ×.
    pub fn close_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        self.remove_thread(index, cx);
    }

    /// Close the active AI thread tab (⌘W). Called by workspace when the Agent has focus.
    pub fn close_active_thread(&mut self, cx: &mut Context<Self>) {
        self.close_thread(self.active, cx);
    }

    /// Restore the most recently closed thread (⌘⇧T: bring back the whole conversation, append at the end, and activate).
    pub fn restore_closed_thread(&mut self, cx: &mut Context<Self>) {
        if let Some(mut closed) = self.closed_threads.pop() {
            if let Err(error) = closed.restore_entries() {
                eprintln!("Failed to restore the closed thread (retryable): {error:#}");
                self.closed_threads.push(closed);
                return;
            }
            let thread = closed.thread;
            self.save_active_draft(cx);
            self.unarchive(&thread.id);
            self.threads.push(thread);
            self.active = self.threads.len() - 1;
            self.reset_transcript_list(true);
            let color = self.active_color();
            let draft = self.threads[self.active].draft.clone();
            self.composer.update(cx, |composer, cx| {
                composer.set_plain_text(&draft, cx);
                composer.set_accent(color, cx);
            });
            cx.notify();
        }
    }

    /// Put a reopened thread back in the list (clear the ledger's archive mark). Forgetting to clear it makes the open tab
    /// get omitted from the next startup restore and silently disappear.
    pub(crate) fn unarchive(&self, thread_id: &str) {
        if let Some(queue) = &self.persist_queue {
            queue.send(persist::PersistJob::Archive {
                thread_id: thread_id.to_string(),
                archived: false,
            });
        } else if let Some(storage) = self.storage.as_ref() {
            if let Err(error) = storage.unarchive_thread(thread_id) {
                eprintln!(
                    "Failed to unarchive the thread (it will disappear next startup): {error:#}"
                );
            }
        }
    }

    /// Open a thread selected from history (#5). Switch to it if already open; otherwise restore, append, and activate.
    /// Returns the index of the opened thread (used by formation mode to show the restored cell, M14; None without storage).
    pub fn open_thread_from_history(
        &mut self,
        id: &str,
        name: &str,
        color_index: usize,
        created_at_ms: i64,
        last_input_at_ms: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.open_stored_thread(
            id,
            name,
            color_index,
            created_at_ms,
            last_input_at_ms,
            RESTORED_TURNS,
            cx,
        )
    }

    /// Body of [`Self::open_thread_from_history`]. `turn_limit` = number of recent turns to restore.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_stored_thread(
        &mut self,
        id: &str,
        name: &str,
        color_index: usize,
        created_at_ms: i64,
        last_input_at_ms: Option<i64>,
        turn_limit: i64,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if let Some(index) = self.threads.iter().position(|thread| thread.id == id) {
            self.switch_thread(index, cx);
            return Some(index);
        }
        let storage = self.storage.clone()?;
        self.save_active_draft(cx);
        self.unarchive(id);
        let mut thread = Thread::empty(name.to_string(), color_index);
        apply_thread_defaults(&mut thread, cx);
        thread.id = id.to_string();
        thread.created_at_ms = created_at_ms;
        thread.last_input_at_ms = last_input_at_ms;
        self.threads.push(thread);
        self.active = self.threads.len() - 1;
        self.renaming = None;
        let color = self.active_color();
        self.composer.update(cx, |composer, cx| {
            composer.set_plain_text("", cx);
            composer.set_accent(color, cx);
        });
        self.reset_transcript_list(true);
        cx.notify();
        // Read the transcript and marks off the UI thread, then fill the tab.
        if storage::is_ui_thread() {
            let thread_id = id.to_string();
            cx.spawn(async move |panel, cx| {
                let id = thread_id.clone();
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_thread_details(&storage, &id, turn_limit) })
                    .await;
                let _ = panel.update(cx, |panel, cx| {
                    panel.apply_loaded_thread(&thread_id, loaded, cx)
                });
            })
            .detach();
        } else {
            // Tests and other non-UI callers: blocking is fine.
            let loaded = load_thread_details(&storage, id, turn_limit);
            self.apply_loaded_thread(id, loaded, cx);
        }
        Some(self.active)
    }

    /// Install the rows read by [`load_thread_details`] into the open tab.
    fn apply_loaded_thread(
        &mut self,
        thread_id: &str,
        details: ThreadDetails,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
        {
            apply_thread_details(thread, details);
            self.reset_transcript_list(true);
            cx.notify();
        }
    }

    /// Move keyboard focus to the composer (input field). Called after tab operations to establish "in Agent" state.
    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.composer.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Whether focus is on any surface within the panel (composer / transcript / ＋context / rename modal).
    /// Used to remember that the project switch happened "while in Agent" and to follow focus to the new project's composer
    /// (the old session's panel leaves the tree on switch, and lost focus would make all keys dead).
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.composer
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
            || self.transcript_focus.contains_focused(window, cx)
            || self
                .context_picker_input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
            || self.renaming.as_ref().is_some_and(|(_, editor)| {
                editor
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
            })
            || self.elicitation_input_focused(window, cx)
    }

    pub(crate) fn save_active_draft(&mut self, cx: &App) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.draft = self.composer.read(cx).plain_text();
        }
    }

    /// Next tab (Chrome ⌘⌥→ / ⌃Tab; wraps from end to start).
    pub fn select_next_thread(&mut self, cx: &mut Context<Self>) {
        if self.threads.len() > 1 {
            self.switch_thread((self.active + 1) % self.threads.len(), cx);
        }
    }

    /// Previous tab (Chrome ⌘⌥← / ⌃⇧Tab; wraps from start to end).
    pub fn select_prev_thread(&mut self, cx: &mut Context<Self>) {
        let count = self.threads.len();
        if count > 1 {
            self.switch_thread((self.active + count - 1) % count, cx);
        }
    }

    /// Move a tab from `from` to `to` (drag reorder). `active` keeps pointing at the same thread.
    pub(crate) fn move_thread(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let count = self.threads.len();
        if from >= count || to >= count || from == to {
            return;
        }
        let thread = self.threads.remove(from);
        self.threads.insert(to, thread);
        // Keep `active` pointing at the same thread (compensate for the index shift from remove→insert).
        self.active = if self.active == from {
            to
        } else {
            let mut active = self.active;
            if from < active {
                active -= 1;
            }
            if to <= active {
                active += 1;
            }
            active
        };
        cx.notify();
    }

    pub(crate) fn add_thread(&mut self, cx: &mut Context<Self>) {
        let index = self.threads.len();
        let mut thread = Thread::empty(default_thread_name(index), index);
        // Open with the default agent plus the previous model/thinking effort (§8 sticky).
        apply_thread_defaults(&mut thread, cx);
        // Permission mode depends on agent advertisements and has no sticky in settings, so inherit it from the previously viewed
        // tab (breaking "mode resets to default every time a tab is opened").
        if let Some(previous) = self.threads.get(self.active) {
            thread.permission_mode = previous.permission_mode.clone();
            // For model/thinking effort too, if sticky is empty (never chosen via pill), inherit the values the previous tab was **actually using**
            // — only for the same agent, so another vendor's spelling is not carried over.
            if previous.agent == thread.agent {
                if thread.model.is_empty() {
                    thread.model = previous.model.clone();
                }
                if thread.effort.is_empty() {
                    thread.effort = previous.effort.clone();
                }
            }
        }
        self.threads.push(thread);
        self.switch_thread(index, cx);
        self.schedule_prewarm(cx);
        cx.notify();
    }

    /// Start modal editing of a thread name (double-click, #4). Uses IME-correct `EditorView::plain`.
    pub(crate) fn start_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.threads.len() {
            return;
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|(editing, _)| *editing == index)
        {
            return; // already editing this same tab
        }
        let color = self.threads[index].color;
        let name = self.threads[index].name.clone();
        // Confirm on Enter (submit_on_enter=true; no Submit on the Enter that confirms IME composition, so no accidental commit).
        let editor = cx.new(|cx| {
            let mut view = EditorView::plain(self.theme.clone(), color, true, cx);
            view.set_plain_text(name.as_ref(), cx);
            view
        });
        cx.subscribe(&editor, |panel, _editor, event, cx| match event {
            ComposerEvent::Submit => panel.confirm_rename(cx),
            // The rename input has a fixed height (one line), so no height tracking is needed.
            ComposerEvent::ContentHeightChanged => {}
        })
        .detach();
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.renaming = Some((index, editor));
        cx.notify();
    }

    /// Commit the rename (Enter). Ignore whitespace-only input. Set the manual-rename flag and persist (#4).
    pub(crate) fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some((index, editor)) = self.renaming.take() else {
            return;
        };
        let text = editor.read(cx).plain_text();
        // Turn `:rocket:` into an emoji (O20, A08, same as Task names).
        let name = ui::emoji::expand_shortcodes(text.trim());
        if !name.is_empty() {
            let mut unseated = None;
            if let Some(thread) = self.threads.get_mut(index) {
                thread.name = SharedString::from(name);
                thread.name_is_custom = true; // do not overwrite with AI auto-naming from now on
                                              // The seat attaches to the seat, not the name (FLEET §5.8-5). Renaming = leaving the seat (preamble removed too).
                if thread.seat.take().is_some() {
                    unseated = Some(thread.id.clone());
                }
            }
            if let Some(id) = unseated {
                self.prompt_context.remove(&id);
            }
            // Save only the name (metadata). Renaming during generation does not write partial bodies to the DB.
            self.persist_thread_meta(index);
            self.persist_custom_name(index);
        }
        cx.notify();
    }

    /// Store the "human named this" mark in the DB (do not overwrite with the agent's title after restart, O2).
    pub(crate) fn persist_custom_name(&self, thread_index: usize) {
        let (Some(storage), Some(thread)) = (self.storage.as_ref(), self.threads.get(thread_index))
        else {
            return;
        };
        if let Some(queue) = &self.persist_queue {
            queue.send(persist::PersistJob::CustomName {
                thread_id: thread.id.clone(),
            });
            return;
        }
        if let Err(error) = storage.set_thread_name_custom(&thread.id, true) {
            eprintln!(
                "Could not save the manual thread-name mark (the agent's title may overwrite it after restart): {error:#}"
            );
        }
    }

    /// Cancel the rename (Esc / switching tabs). Discard the input.
    pub(crate) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            cx.notify();
        }
    }

    /// Thread-name change modal. Embedding EditorView in a narrow tab clips the input and
    /// made it impossible to tell whether IME composition was active, so input, explanation, and confirm live on a separate surface.
    pub(crate) fn render_rename_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (index, editor) = self.renaming.as_ref()?;
        let thread = self.threads.get(*index)?;
        let theme = self.theme.clone();
        let color = thread.color;

        let button = |id: &'static str, label: SharedString, primary: bool| {
            div()
                .id(id)
                .px(px(13.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { color } else { theme.border })
                .bg(if primary {
                    color.alpha(0.16)
                } else {
                    theme.bg1
                })
                .text_size(px(12.))
                .text_color(if primary { color } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(label)
        };

        let card = div()
            .w(px(300.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    this.cancel_rename(cx);
                    // Do not bubble to the parent (panel root)'s Esc, i.e. closing the rename must not interrupt
                    // a running turn.
                    cx.stop_propagation();
                }
            }))
            // Do not propagate card actions to the cancel surface behind it or to composer focus.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.stop_propagation()),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("agent.rename_thread_title"))),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("agent.rename_thread_label"))),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color)
                    .bg(theme.bg0)
                    .overflow_hidden()
                    .child(editor.clone()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("agent.rename_thread_hint"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button(
                            "rename-thread-cancel",
                            SharedString::from(i18n::t!("agent.rename_thread_cancel")),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.cancel_rename(cx)),
                        ),
                    )
                    .child(
                        button(
                            "rename-thread-confirm",
                            SharedString::from(i18n::t!("agent.rename_thread_confirm")),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.confirm_rename(cx)),
                        ),
                    ),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.45))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.cancel_rename(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

impl AgentPanel {
    /// Do not hold on to a closed conversation's body and layout via caches.
    pub(crate) fn release_transcript_caches(&mut self) {
        *self.markdown_cache.borrow_mut() = MarkdownBlockCache::default();
        *self.syntax_cache.borrow_mut() = SyntaxHighlightCache::default();
        *self.styled_text_cache.borrow_mut() = StyledTextEntityCache::default();
        *self.link_cache.borrow_mut() = TranscriptLinkCache::default();
        self.transcript_regions.borrow_mut().clear();
    }

    /// Swap the theme (theme selector live preview / switch). Propagate to the composer too.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        *self.styled_text_cache.borrow_mut() = StyledTextEntityCache::default();
        self.composer
            .update(cx, |composer, cx| composer.set_theme(theme, cx));
        cx.notify();
    }

    /// Public entry for creating a new thread (called by workspace's ⌘⇧A).
    pub fn new_thread(&mut self, cx: &mut Context<Self>) {
        self.add_thread(cx);
    }

    /// End of the first-run walkthrough (UI-SPEC §12): use the current thread if empty; otherwise create a new one and
    /// align it with `agent`. The first window has one empty thread at startup, whose agent is determined before the walkthrough
    /// (if the walkthrough enables another agent, they would disagree), so use the re-selection path to align them.
    pub fn start_first_thread(&mut self, agent: &str, cx: &mut Context<Self>) {
        let empty = self
            .threads
            .get(self.active)
            .is_some_and(|thread| thread.entries.is_empty() && !thread.running);
        if !empty {
            self.add_thread(cx);
        }
        let current = self
            .threads
            .get(self.active)
            .map(|thread| thread.agent.clone());
        if current.as_deref() != Some(agent) {
            self.select_option(Selector::Agent, SharedString::from(agent.to_string()), cx);
        }
    }

    /// Create a new thread with a chosen agent (B28, palette "AI: New Thread (Codex)", etc.).
    /// After creating it, swap via the same path as agent selection (fold the prewarmed session and relaunch).
    pub fn new_thread_with_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.add_thread(cx);
        let current = self
            .threads
            .get(self.active)
            .map(|thread| thread.agent.clone());
        if current.as_deref() != Some(agent) {
            self.select_option(Selector::Agent, SharedString::from(agent.to_string()), cx);
        }
    }

    /// Create a new thread and return its index (formation grid's ＋Agent = launch a new agent, M14).
    /// `add_thread` appends at the end and switches there, so the new index is the last one.
    pub fn new_thread_index(&mut self, cx: &mut Context<Self>) -> usize {
        self.add_thread(cx);
        self.threads.len().saturating_sub(1)
    }

    /// Acquire a supervisor thread (P6): activate a name-matching thread if present; otherwise create and rename one.
    /// pinned = reuse by name (set `name_is_custom` to prevent auto-naming overwrites).
    /// Match a pinned thread by name (create if absent). `aliases` are alternative names treated as the same thread,
    /// used to pick up threads still named in the previous language after a display-language switch.
    pub fn ensure_named_thread(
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
            self.switch_thread(index, cx);
            // Do not change the name of a thread matched by name (if the agent's conversation title changes it,
            // it will no longer be found). Re-apply the mark to rows without one (e.g. restored from an older DB).
            let newly_marked = self
                .threads
                .get_mut(index)
                .is_some_and(|thread| !std::mem::replace(&mut thread.name_is_custom, true));
            if newly_marked {
                self.persist_custom_name(index);
            }
            return index;
        }
        let index = self.acquire_thread(Some(agent.to_string()), cx);
        if let Some(thread) = self.threads.get_mut(index) {
            thread.name = SharedString::from(name.to_string());
            thread.name_is_custom = true;
        }
        self.persist_custom_name(index);
        index
    }

    /// Whether a thread is busy (running or awaiting approval). Used by supervisor wake's "don't stack" check (P6).
    pub fn thread_busy(&self, index: usize) -> bool {
        self.threads
            .get(index)
            .is_some_and(|thread| thread.running || thread.pending_permission.is_some())
    }

    /// For IPC spawn (P5): reuse an unused empty thread (no entries, never run) if available,
    /// otherwise create one. If `agent` is given, swap the destination agent. Returns the activated index.
    pub fn acquire_thread(&mut self, agent: Option<String>, cx: &mut Context<Self>) -> usize {
        let reusable = self.threads.iter().position(|thread| {
            thread.entries.is_empty() && !thread.running && thread.done.is_none()
        });
        let index = match reusable {
            Some(index) => {
                self.switch_thread(index, cx);
                index
            }
            None => self.new_thread_index(cx),
        };
        if let Some(agent) = agent {
            if let Some(thread) = self.threads.get_mut(index) {
                thread.agent = SharedString::from(agent);
            }
        }
        cx.notify();
        index
    }
}
