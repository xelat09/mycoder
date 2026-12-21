//! Hover-row actions on transcript entries (P4 trust loop): Retry, Edit and Fork.
//!
//! - **Retry** re-sends the last prompt when its turn failed or was interrupted without a
//!   real agent reply. It shares the send path with [`AgentPanel::resend_last_prompt_at`]
//!   (used after sign-in) and keeps exactly one user entry for the prompt.
//! - **Edit** puts the last prompt back into the composer (focused) without touching the
//!   transcript, so sending creates a new message and the old turn stays readable.
//! - **Fork** opens a new thread seeded with the handoff excerpt of the conversation up to
//!   that entry ([`crate::history::handoff_preamble`]) and a visible "forked from" marker.
//!
//! The buttons follow the existing action-row pattern (hover row, 28px square) and the P3
//! focus conventions: each is a tab stop with a keyboard-only focus ring, and Enter/Space
//! activate the same handler as a click.

use super::*;

use gpui::Role;

/// One action offered on a transcript entry's hover row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryAction {
    /// Re-send the last prompt after a failed or interrupted turn.
    Retry,
    /// Put the last prompt back in the composer (the old turn stays in the transcript).
    Edit,
    /// Start a new thread seeded with an excerpt up to this entry.
    Fork,
}

impl EntryAction {
    fn id(self) -> &'static str {
        match self {
            Self::Retry => "entry-retry",
            Self::Edit => "entry-edit",
            Self::Fork => "entry-fork",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Retry => "↻",
            Self::Edit => "✎",
            Self::Fork => "⑂",
        }
    }

    fn label(self) -> SharedString {
        match self {
            Self::Retry => i18n::t!("agent.retry_tip").into(),
            Self::Edit => i18n::t!("agent.edit_tip").into(),
            Self::Fork => i18n::t!("agent.fork_tip").into(),
        }
    }
}

/// The "⚠ Error: …" line a failed turn pushes (`fail_turn` / `AgentEvent::Failed`), recognized
/// by the same localized prefix those paths use (no parallel state to keep in sync).
fn is_error_entry(entry: &Entry) -> bool {
    let prefix = i18n::t!("agent.error_prefix", "message" => "");
    match entry {
        Entry::Agent(text) => text.starts_with(prefix.trim_end()),
        _ => false,
    }
}

/// Index of the last user entry when its turn can be retried: it ended in an error line, was
/// folded as interrupted, or produced no agent reply at all. `None` for a running/blocked
/// thread, while sign-in is required, or when the last turn produced a real reply.
pub(crate) fn retry_target(thread: &Thread) -> Option<usize> {
    if thread.running
        || thread.auth_required
        || thread.pending_permission.is_some()
        || thread.pending_elicitation.is_some()
    {
        return None;
    }
    let last_user = thread
        .entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::User(_)))?;
    let tail = thread.entries.get(last_user + 1..).unwrap_or_default();
    // Anything but the error line counts as a reply: the agent answered.
    if tail
        .iter()
        .any(|entry| matches!(entry, Entry::Agent(_)) && !is_error_entry(entry))
    {
        return None;
    }
    let failed_or_interrupted = tail.last().is_some_and(is_error_entry)
        || thread.done == Some(TurnEnd::Interrupted)
        // No entry after the prompt: the turn never produced anything (interrupted or lost).
        // A thread latched as completed is not retried (it just had no textual body).
        || (tail.is_empty() && thread.done != Some(TurnEnd::Completed));
    failed_or_interrupted.then_some(last_user)
}

/// Actions to draw on entry `index`: Retry on the failed last turn's prompt, Edit on the last
/// prompt, Fork on any user or agent message.
fn entry_actions(thread: &Thread, index: usize, entry: &Entry) -> Vec<EntryAction> {
    let last_user = thread
        .entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::User(_)));
    let mut actions = Vec::new();
    if retry_target(thread) == Some(index) {
        actions.push(EntryAction::Retry);
    }
    if last_user == Some(index) {
        actions.push(EntryAction::Edit);
    }
    if matches!(entry, Entry::User(_) | Entry::Agent(_)) {
        actions.push(EntryAction::Fork);
    }
    actions
}

impl AgentPanel {
    /// Hover-row actions for one transcript entry (rendered by `render_transcript_item`).
    pub(crate) fn render_entry_actions(
        &self,
        index: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(thread) = self.threads.get(self.active) else {
            return Vec::new();
        };
        let actions = entry_actions(thread, index, entry);
        actions
            .into_iter()
            .map(|action| self.render_entry_action(index, action, cx))
            .collect()
    }

    /// One 28px square action button: mouse click, Tab stop, Enter/Space, tooltip, a11y label.
    fn render_entry_action(
        &self,
        index: usize,
        action: EntryAction,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let hover_theme = theme.clone();
        let focus_theme = theme.clone();
        let label = action.label();
        div()
            .id((action.id(), index))
            .role(Role::Button)
            .aria_label(label.clone())
            // P3: a real tab stop; the ring shows only for keyboard focus.
            .tab_index(0)
            .size(px(ENTRY_CONTROL_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg2)
            .text_size(px(14.))
            .text_color(theme.fg2)
            .cursor_pointer()
            .hover(move |style| style.text_color(hover_theme.fg0).bg(hover_theme.bg3))
            .focus_visible(move |style| {
                style
                    .border_color(focus_theme.fg1)
                    .text_color(focus_theme.fg0)
            })
            .child(action.glyph())
            .tooltip(Tooltip::text(label, theme))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.perform_entry_action(action, index, window, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.perform_entry_action(action, index, window, cx);
                }
            }))
            .into_any_element()
    }

    fn perform_entry_action(
        &mut self,
        action: EntryAction,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EntryAction::Retry => self.retry_last_turn_at(self.active, cx),
            EntryAction::Edit => self.edit_entry_in_composer(index, window, cx),
            EntryAction::Fork => {
                self.fork_thread_at(index, cx);
            }
        }
    }

    /// Re-send the last prompt after a failed or interrupted turn. The failed tail is dropped but
    /// the prompt is kept for [`Self::resend_last_prompt_at`], which pops and sends it exactly once.
    pub(crate) fn retry_last_turn_at(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        if retry_target(thread).is_none() {
            return;
        }
        let Some(last_user) = thread
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User(_)))
        else {
            return;
        };
        thread.entries.truncate(last_user + 1);
        // Dropped entries may already be in the DB; keep the save cursor inside the
        // transcript so entries appended by the retried turn are still persisted.
        thread.persisted_entries = thread.persisted_entries.min(thread.entries.len());
        self.resend_last_prompt_at(thread_index, cx);
    }

    /// Put a user entry's text back in the composer and focus it. The transcript is left
    /// untouched: sending creates a new message and the old turn stays readable.
    pub(crate) fn edit_entry_in_composer(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.entries.get(index))
            .and_then(|entry| match entry {
                Entry::User(text) => Some(text.to_string()),
                _ => None,
            })
        else {
            return;
        };
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.draft = text.clone();
        }
        self.composer
            .update(cx, |composer, cx| composer.set_plain_text(&text, cx));
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Open a new thread seeded with the handoff excerpt of this conversation up to `index`
    /// (an approximate fork: the agent has no old session, the excerpt carries the context)
    /// and a visible "forked from" marker. The agent/model selection is preserved.
    pub(crate) fn fork_thread_at(&mut self, index: usize, cx: &mut Context<Self>) -> Option<usize> {
        let source = self.threads.get(self.active)?;
        let upto = index.min(source.entries.len().checked_sub(1)?);
        let mut excerpt =
            crate::history::handoff_preamble(source.entries.get(..=upto)?, &source.touched_files)?;
        // A pending handoff preamble of the source is older context: keep it in front.
        if let Some(existing) = source.handoff_preamble.as_deref() {
            excerpt = format!("{existing}\n\n{excerpt}");
        }
        let source_name = source.name.clone();
        let agent = source.agent.clone();
        let model = source.model.clone();
        let effort = source.effort.clone();
        let permission_mode = source.permission_mode.clone();
        let current_mode_id = source.current_mode_id.clone();
        let options = source.options.clone();
        let chat = source.chat.clone();
        let last_prompt =
            source
                .entries
                .iter()
                .take(upto + 1)
                .rev()
                .find_map(|entry| match entry {
                    Entry::User(text) => Some(text.clone()),
                    _ => None,
                });
        self.add_thread(cx);
        let forked = self.active;
        if let Some(thread) = self.threads.get_mut(forked) {
            thread.name = SharedString::from(i18n::t!(
                "agent.fork_thread_name",
                "thread" => source_name.as_ref()
            ));
            thread.agent = agent;
            thread.model = model;
            thread.effort = effort;
            thread.permission_mode = permission_mode;
            thread.current_mode_id = current_mode_id;
            thread.options = options;
            thread.chat = chat;
            thread.last_prompt = last_prompt;
            thread.handoff_preamble = Some(excerpt);
            thread.session_note = Some(SharedString::from(i18n::t!("agent.handoff_note")));
            thread
                .entries
                .push(Entry::Notice(SharedString::from(i18n::t!(
                    "agent.forked_from",
                    "thread" => source_name.as_ref()
                ))));
        }
        // `add_thread` prewarmed the default agent before the override above; reserve again
        // so the prewarm runs with the preserved agent.
        self.schedule_prewarm(cx);
        self.persist_thread(forked);
        cx.notify();
        Some(forked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatThreadState;

    fn panel_with_temp_settings<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
    ) -> (Entity<AgentPanel>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_agent_actions_{label}_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&root).expect("You can create a working directory");
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"agent_prewarm":false}"#).expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings), None, cx));
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        (panel, cx, root)
    }

    fn entries_plain(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(entry_plain_text).collect()
    }

    /// Retry is offered only on the failed last turn's prompt and re-sends it once, leaving
    /// exactly one user entry (the error line is replaced by the retried turn).
    #[gpui::test]
    fn retry_after_a_failed_turn_resends_once(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "retry");
        let (command_tx, mut command_rx) = mpsc::unbounded::<SessionCommand>();
        panel.update_in(cx, |panel, _window, cx| {
            let index = panel.active;
            panel.dest_cwd = Some(root.clone());
            let thread = &mut panel.threads[index];
            thread.command_tx = Some(command_tx);
            thread.entries = vec![
                Entry::User("fix the rope".into()),
                Entry::Agent(i18n::t!("agent.error_prefix", "message" => "boom").into()),
            ];
            thread.persisted_entries = thread.entries.len();
            assert_eq!(retry_target(thread), Some(0));
            panel.retry_last_turn_at(index, cx);
            let users: Vec<String> = panel.threads[index]
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::User(text) => Some(text.to_string()),
                    _ => None,
                })
                .collect();
            assert_eq!(users, vec!["fix the rope".to_string()]);
            assert!(panel.threads[index].running);
            assert!(retry_target(&panel.threads[index]).is_none());
        });
        match command_rx.try_recv() {
            Ok(SessionCommand::Prompt(prompt)) => assert_eq!(prompt, "fix the rope"),
            other => panic!("expected one prompt, got {other:?}"),
        }
        assert!(command_rx.try_recv().is_err(), "sent exactly once");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Edit loads the last prompt into the composer and focuses it, without changing the
    /// transcript (the old turn stays; sending makes a new message).
    #[gpui::test]
    fn edit_fills_the_composer_without_touching_the_transcript(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "edit");
        panel.update_in(cx, |panel, window, cx| {
            let index = panel.active;
            panel.threads[index].entries = vec![
                Entry::User("first".into()),
                Entry::Agent("answer".into()),
                Entry::User("second try".into()),
            ];
            let before = entries_plain(&panel.threads[index].entries);
            panel.edit_entry_in_composer(2, window, cx);
            assert_eq!(panel.composer.read(cx).plain_text(), "second try");
            assert!(panel.composer.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(entries_plain(&panel.threads[index].entries), before);
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fork opens a new thread in the same panel whose excerpt stops at the message and whose
    /// transcript carries the marker; agent/model selection carries over.
    #[gpui::test]
    fn a_fork_opens_a_new_thread_with_the_excerpt_and_a_marker(cx: &mut gpui::TestAppContext) {
        let (panel, cx, root) = panel_with_temp_settings(cx, "fork");
        panel.update_in(cx, |panel, _window, cx| {
            let source = panel.active;
            let chat = ChatThreadState {
                dir: Some(root.join("chat")),
                write_grants: vec![root.join("note.txt")],
                pinned: true,
            };
            {
                let thread = &mut panel.threads[source];
                thread.name = "rope design".into();
                thread.agent = "Claude Code".into();
                thread.model = "fable".into();
                thread.effort = "high".into();
                thread.chat = Some(chat.clone());
                thread.entries = vec![
                    Entry::User("alpha question".into()),
                    Entry::Agent("alpha answer".into()),
                    Entry::User("beta question".into()),
                    Entry::Agent("beta answer".into()),
                ];
            }
            let forked = panel.fork_thread_at(1, cx).expect("fork opens");
            assert_ne!(forked, source);
            assert_eq!(panel.active, forked);
            let thread = &panel.threads[forked];
            assert_eq!(thread.agent.as_ref(), "Claude Code");
            assert_eq!(thread.model.as_ref(), "fable");
            assert_eq!(thread.effort.as_ref(), "high");
            assert_eq!(thread.chat, Some(chat), "a fork stays a chat thread");
            assert_eq!(
                thread.name.as_ref(),
                i18n::t!("agent.fork_thread_name", "thread" => "rope design")
            );
            let excerpt = thread.handoff_preamble.as_deref().expect("excerpt");
            assert!(excerpt.contains("alpha question"), "{excerpt}");
            assert!(excerpt.contains("alpha answer"), "{excerpt}");
            assert!(!excerpt.contains("beta"), "{excerpt}");
            let marker = i18n::t!("agent.forked_from", "thread" => "rope design");
            assert!(
                thread
                    .entries
                    .iter()
                    .any(|entry| matches!(entry, Entry::Notice(text) if text.as_ref() == marker)),
                "marker {marker:?} missing from {:?}",
                entries_plain(&thread.entries)
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Which actions a row offers: Retry only on the failed last prompt, Edit only on the last
    /// prompt, Fork on every user/agent message.
    #[test]
    fn entry_actions_follow_the_turn_state() {
        let mut thread = Thread::empty("t", 0);
        thread.entries = vec![
            Entry::User("old".into()),
            Entry::Agent("answer".into()),
            Entry::User("new".into()),
            Entry::Agent(i18n::t!("agent.error_prefix", "message" => "boom").into()),
        ];
        let actions =
            |thread: &Thread, index: usize| entry_actions(thread, index, &thread.entries[index]);
        assert_eq!(actions(&thread, 0), vec![EntryAction::Fork]);
        assert_eq!(actions(&thread, 1), vec![EntryAction::Fork]);
        assert_eq!(
            actions(&thread, 2),
            vec![EntryAction::Retry, EntryAction::Edit, EntryAction::Fork]
        );
        assert_eq!(actions(&thread, 3), vec![EntryAction::Fork]);
        // A completed reply is not retried.
        thread.entries.pop();
        thread.entries.push(Entry::Agent("done".into()));
        assert!(retry_target(&thread).is_none());
        // An interrupt fold with no reply is.
        thread.entries.pop();
        thread.done = Some(TurnEnd::Interrupted);
        assert_eq!(retry_target(&thread), Some(2));
    }
}
