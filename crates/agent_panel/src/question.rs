//! Pending agent questions (ACP Elicitation): the inline transcript turn, its choices and
//! Other inputs, keyboard focus, and the answer sent back to the agent.
//!
//! A question is a normal transcript entry ([`QuestionRecord`]) so the conversation keeps it
//! after it is answered; the live, non-serializable part (response channel, input editors,
//! focus) lives in [`PendingElicitation`] on the thread.

mod focus;
mod view;

#[cfg(test)]
mod tests;

use super::*;
use focus::*;

/// A question with choices posed by the agent (Elicitation), waiting for an answer.
/// Shown inline in the transcript until answered; the turn is blocked until then.
pub(crate) struct PendingElicitation {
    /// Index of the [`Entry::Question`] this belongs to (the entry is updated in place).
    pub(crate) entry_index: usize,
    /// The question text (`CreateElicitationRequest.message`).
    pub(crate) message: SharedString,
    /// Selectable fields (after acp_client has rejected unsupported form types).
    pub(crate) fields: Vec<ElicitationField>,
    /// Current selections per field (field.name → chosen values). Single-select has one element; multi-select
    /// toggles on each click.
    pub(crate) selections: std::collections::BTreeMap<String, Vec<String>>,
    /// Free-text fields: field.name → input. Only present for questions with an Other option.
    pub(crate) custom_inputs: std::collections::BTreeMap<String, Entity<EditorView>>,
    /// Copies of free-text input (field.name → current text). Rendering and the "answered" check read these.
    pub(crate) custom_texts: std::collections::BTreeMap<String, String>,
    /// Answer channel: `Some(selections)` = Accept / `None` = Decline. Dropping it also declines.
    pub(crate) respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
    /// Time the question arrived (Action Required sorts by longest wait).
    pub(crate) since: std::time::Instant,
    /// Keyboard focus of the card and the option/input it points at.
    pub(crate) focus: QuestionFocus,
    /// Take keyboard focus once when the card first appears on the active thread.
    pub(crate) needs_focus: bool,
    /// Subscriptions for free-text fields (copies, Enter confirmation and Tab). Removed along with the question.
    pub(crate) _subscriptions: Vec<gpui::Subscription>,
}

/// Everything an incoming ACP elicitation carries into the UI (grouped to keep the
/// constructor readable).
pub(crate) struct QuestionArrival {
    pub(crate) entry_index: usize,
    /// Keys the input subscriptions: thread indices shift, ids do not.
    pub(crate) thread_id: String,
    pub(crate) message: String,
    pub(crate) fields: Vec<ElicitationField>,
    pub(crate) respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
    pub(crate) theme: Theme,
    pub(crate) color: Hsla,
}

impl PendingElicitation {
    /// Build the live half of the question at `arrival.entry_index`. For questions with an Other
    /// option, prepare a free-text field, subscribe to its copies and Enter confirmation.
    pub(crate) fn new(arrival: QuestionArrival, cx: &mut Context<AgentPanel>) -> Self {
        let QuestionArrival {
            entry_index,
            thread_id,
            message,
            fields,
            respond,
            theme,
            color,
        } = arrival;
        let mut custom_inputs = std::collections::BTreeMap::new();
        let mut subscriptions = Vec::new();
        for field in fields.iter().filter(|field| field.custom_answer.is_some()) {
            // Confirm on Enter (do not emit Submit for the Enter that confirms IME composition).
            let input = cx.new(|cx| {
                let mut input = EditorView::plain(theme.clone(), color, true, cx);
                input.set_typography(12.0, 4, cx);
                input
            });
            let (thread, name) = (thread_id.clone(), field.name.clone());
            subscriptions.push(cx.observe(&input, move |panel, input, cx| {
                let text = input.read(cx).plain_text();
                panel.note_custom_answer(&thread, &name, text, cx);
            }));
            let thread = thread_id.clone();
            subscriptions.push(cx.subscribe(
                &input,
                move |panel, _input, event: &ComposerEvent, cx| {
                    if matches!(event, ComposerEvent::Submit) {
                        panel.submit_elicitation_from_input(&thread, cx);
                    }
                },
            ));
            custom_inputs.insert(field.name.clone(), input);
        }
        Self {
            entry_index,
            message: SharedString::from(message),
            fields,
            selections: std::collections::BTreeMap::new(),
            custom_inputs,
            custom_texts: std::collections::BTreeMap::new(),
            respond,
            since: std::time::Instant::now(),
            focus: QuestionFocus::new(cx),
            needs_focus: true,
            _subscriptions: subscriptions,
        }
    }

    /// Current free-text value (trimmed; empty if nothing typed).
    pub(crate) fn custom_text(&self, field_name: &str) -> &str {
        self.custom_texts
            .get(field_name)
            .map(|text| text.trim())
            .unwrap_or("")
    }

    /// Whether the question is answered: selected an option or typed free text.
    pub(crate) fn answered(&self, field: &ElicitationField) -> bool {
        let picked = self
            .selections
            .get(&field.name)
            .is_some_and(|values| !values.is_empty());
        picked || (field.custom_answer.is_some() && !self.custom_text(&field.name).is_empty())
    }

    /// The answer to return. `Some` only when every field is answered. Selections include only chosen
    /// questions; free text includes typed questions under the Other field's name (both if both exist;
    /// the agent decides how to interpret them).
    pub(crate) fn answers(&self) -> Option<Vec<(String, Vec<String>)>> {
        if !self.fields.iter().all(|field| self.answered(field)) {
            return None;
        }
        let mut answers = Vec::new();
        for field in &self.fields {
            if let Some(values) = self
                .selections
                .get(&field.name)
                .filter(|values| !values.is_empty())
            {
                answers.push((field.name.clone(), values.clone()));
            }
            let text = self.custom_text(&field.name);
            if let Some(custom_name) = field.custom_answer.as_ref().filter(|_| !text.is_empty()) {
                answers.push((custom_name.clone(), vec![text.to_string()]));
            }
        }
        Some(answers)
    }
}

impl Thread {
    /// Close a pending question because it was declined, or because its turn ended or was
    /// interrupted. Records the outcome on the entry and returns its index (for remeasuring).
    /// Dropping the response channel is a decline on the agent side.
    pub(crate) fn settle_question(&mut self, outcome: QuestionOutcome) -> Option<usize> {
        let pending = self.pending_elicitation.take()?;
        if outcome == QuestionOutcome::Declined {
            pending.respond.unbounded_send(None).ok();
        }
        if let Some(Entry::Question(record)) = self.entries.get_mut(pending.entry_index) {
            record.outcome = Some(outcome);
        }
        Some(pending.entry_index)
    }
}

impl AgentPanel {
    /// Take keyboard focus once when a waiting question first appears at the tail
    /// (unless a draft is being written), so its choices work without a click.
    /// Called while the transcript item renders, so the list is only read after the frame.
    pub(crate) fn maybe_focus_question(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let needs_focus = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .is_some_and(|pending| pending.entry_index == index && pending.needs_focus);
        if !needs_focus || !window.is_window_active() {
            return;
        }
        cx.defer_in(window, |panel, window, cx| {
            let Some(pending) = panel
                .threads
                .get_mut(panel.active)
                .and_then(|thread| thread.pending_elicitation.as_mut())
            else {
                return;
            };
            if !std::mem::take(&mut pending.needs_focus) {
                return;
            }
            if panel.transcript_list.is_scrolled_to_end() == Some(false)
                || !panel.composer.read(cx).plain_text().is_empty()
            {
                return;
            }
            let handle = pending.focus.handle.clone();
            window.focus(&handle, cx);
        });
    }

    /// The list cached this item's height; a question changes height when it is answered.
    fn remeasure_question(&self, thread_index: usize, entry_index: usize) {
        if thread_index == self.active {
            self.transcript_list
                .remeasure_items(entry_index..entry_index + 1);
        }
    }

    /// Press one choice of the active question. Replace for single-select; **toggle** for
    /// multi-select. A question with exactly one single-select field submits immediately;
    /// otherwise collect choices and confirm with Submit.
    pub(crate) fn choose_elicitation_option(
        &mut self,
        field_name: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let submit_now = if let Some(thread) = self.threads.get_mut(self.active) {
            let Some(pending) = thread.pending_elicitation.as_mut() else {
                return;
            };
            let multi = pending
                .fields
                .iter()
                .find(|field| field.name == field_name)
                .is_some_and(|field| field.multi);
            let selected = pending.selections.entry(field_name).or_default();
            if multi {
                match selected.iter().position(|chosen| chosen == &value) {
                    Some(index) => {
                        selected.remove(index);
                    }
                    None => selected.push(value),
                }
            } else {
                *selected = vec![value];
            }
            !multi && pending.fields.len() == 1
        } else {
            return;
        };
        if submit_now {
            self.submit_elicitation(cx);
        } else {
            cx.notify();
        }
    }

    /// Submit the active question.
    pub(crate) fn submit_elicitation(&mut self, cx: &mut Context<Self>) {
        self.submit_elicitation_at(self.active, cx);
    }

    /// Submit the question at `thread_index` if every field is answered. Returns false (and
    /// sends nothing) otherwise.
    pub(crate) fn submit_elicitation_at(
        &mut self,
        thread_index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return false;
        };
        let Some(pending) = thread.pending_elicitation.as_ref() else {
            return false;
        };
        let Some(answers) = pending.answers() else {
            return false;
        };
        let labels = answer_labels(pending, &answers);
        let entry_index = pending.entry_index;
        let Some(pending) = thread.pending_elicitation.take() else {
            return false;
        };
        pending.respond.unbounded_send(Some(answers)).ok();
        if let Some(Entry::Question(record)) = thread.entries.get_mut(entry_index) {
            record.answer = labels;
            record.outcome = Some(QuestionOutcome::Answered);
        }
        self.remeasure_question(thread_index, entry_index);
        self.sync_running_registry(cx);
        cx.notify();
        true
    }

    /// Free-text input changed: keep the copy the renderer and "answered" check read.
    pub(crate) fn note_custom_answer(
        &mut self,
        thread_id: &str,
        field_name: &str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .thread_index_by_id(thread_id)
            .and_then(|index| self.threads[index].pending_elicitation.as_mut())
        else {
            return;
        };
        if pending.custom_texts.get(field_name) != Some(&text) {
            pending.custom_texts.insert(field_name.to_string(), text);
            cx.notify();
        }
    }

    /// Enter in an Other field: submit when the question is complete, otherwise walk to the
    /// next stop so Enter keeps moving through the card.
    pub(crate) fn submit_elicitation_from_input(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.thread_index_by_id(thread_id) else {
            return;
        };
        if self.submit_elicitation_at(index, cx) {
            self.focus_composer_any_window(cx);
        } else if index == self.active {
            self.move_question_target(1, true);
            let handle = self.current_question_focus_handle(cx);
            if let (Some(handle), Some(window)) = (handle, cx.active_window()) {
                window
                    .update(cx, |_, window, cx| window.focus(&handle, cx))
                    .ok();
            }
        }
    }

    /// Focus the composer without a `Window` (called from entity subscriptions).
    fn focus_composer_any_window(&self, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx).focus_handle(cx);
        if let Some(window) = cx.active_window() {
            window
                .update(cx, |_, window, cx| window.focus(&composer, cx))
                .ok();
        }
    }

    /// Activate a specific thread from a herd row / ⌘O / Fleet's Answer (M14 focus-follows).
    /// `index` matches the order of `statuses()`/`beacons()` (tab order). Out of range is a
    /// no-op. A waiting question retakes the keyboard once it is on screen.
    pub fn focus_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        self.switch_thread(index, cx);
        // Deliberately opened = seen (unlike a ⌃Tab pass-through, no dwell wait).
        self.mark_thread_viewed(index, cx);
        self.retake_question_focus(index);
    }

    /// Let a waiting question take the keyboard again the next time its thread is shown,
    /// and bring it into view (Fleet's Answer can be pressed while reading further up).
    pub(crate) fn retake_question_focus(&mut self, index: usize) {
        if let Some(pending) = self
            .threads
            .get_mut(index)
            .and_then(|thread| thread.pending_elicitation.as_mut())
        {
            pending.needs_focus = true;
            self.transcript_list
                .scroll_to_reveal_item(pending.entry_index);
        }
    }

    /// Whether the active question (its card or one of its inputs) has focus.
    pub(crate) fn elicitation_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .is_some_and(|pending| {
                pending.focus.handle.is_focused(window)
                    || pending
                        .custom_inputs
                        .values()
                        .any(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
            })
    }

    /// Whether one of the Other inputs (not just the card) has focus.
    fn question_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .is_some_and(|pending| {
                pending
                    .custom_inputs
                    .values()
                    .any(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
            })
    }

    /// Move keyboard focus to the active question's card.
    pub(crate) fn focus_question_card(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .map(|pending| pending.focus.handle.clone())
        {
            window.focus(&handle, cx);
        }
    }

    /// Move the active question's stop by `delta` (no window). Shared by keys and Enter.
    fn move_question_target(&mut self, delta: isize, wrap: bool) {
        if let Some(pending) = self
            .threads
            .get_mut(self.active)
            .and_then(|thread| thread.pending_elicitation.as_mut())
        {
            pending.move_target(delta, wrap);
        }
    }

    /// Move the stop and put focus on it (card, or the Other input it points at).
    pub(crate) fn move_question_target_from(
        &mut self,
        window: &mut Window,
        delta: isize,
        wrap: bool,
        cx: &mut Context<Self>,
    ) {
        self.move_question_target(delta, wrap);
        self.focus_current_question_target(window, cx);
        cx.notify();
    }

    /// Focus target of the question's current stop: an Other input, or the card itself.
    fn current_question_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        let pending = self
            .threads
            .get(self.active)?
            .pending_elicitation
            .as_ref()?;
        match pending.current_target() {
            Some(QuestionTarget::Custom { field }) => {
                let field = pending.fields.get(field)?;
                let input = pending.custom_inputs.get(&field.name)?;
                Some(input.read(cx).focus_handle(cx))
            }
            _ => Some(pending.focus.handle.clone()),
        }
    }

    /// Focus whatever the question's current stop is.
    pub(crate) fn focus_current_question_target(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.current_question_focus_handle(cx) {
            window.focus(&handle, cx);
        }
    }

    /// Activate the current stop: choose an option, or focus the Other input.
    fn activate_question_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.pending_elicitation.as_ref())
            .and_then(|pending| pending.current_target())
        else {
            self.move_question_target_from(window, 1, false, cx);
            return;
        };
        match target {
            QuestionTarget::Option { field, option } => {
                let Some((field_name, value)) = self
                    .threads
                    .get(self.active)
                    .and_then(|thread| thread.pending_elicitation.as_ref())
                    .and_then(|pending| pending.fields.get(field))
                    .and_then(|field| {
                        field
                            .options
                            .get(option)
                            .map(|choice| (field.name.clone(), choice.value.clone()))
                    })
                else {
                    return;
                };
                self.choose_elicitation_option(field_name, value, cx);
                if self
                    .threads
                    .get(self.active)
                    .is_some_and(|thread| thread.pending_elicitation.is_none())
                {
                    self.focus_composer(window, cx);
                } else {
                    self.focus_question_card(window, cx);
                }
            }
            QuestionTarget::Custom { .. } => self.focus_current_question_target(window, cx),
            QuestionTarget::Submit => {
                if self.submit_elicitation_at(self.active, cx) {
                    self.focus_composer(window, cx);
                }
            }
        }
    }

    /// Keys on the question card: arrows move, Enter/Space activate, Tab walks, Esc declines.
    /// While an Other input has focus only Esc and Tab are handled (the editor owns the rest).
    pub(crate) fn on_question_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.question_input_focused(window, cx) {
            match key {
                "escape" => {
                    self.focus_question_card(window, cx);
                    cx.stop_propagation();
                }
                "tab" => {
                    let delta = if modifiers.shift { -1 } else { 1 };
                    self.move_question_target_from(window, delta, true, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        match key {
            "escape" => {
                self.decline_elicitation(cx);
                self.focus_composer(window, cx);
                cx.stop_propagation();
            }
            "tab" => {
                let delta = if modifiers.shift { -1 } else { 1 };
                self.move_question_target_from(window, delta, true, cx);
                cx.stop_propagation();
            }
            "up" | "left" => {
                self.move_question_target_from(window, -1, false, cx);
                cx.stop_propagation();
            }
            "down" | "right" => {
                self.move_question_target_from(window, 1, false, cx);
                cx.stop_propagation();
            }
            "enter" | "space" => {
                self.activate_question_target(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Decline the active question: record it and return "no answer" to the agent.
    pub(crate) fn decline_elicitation(&mut self, cx: &mut Context<Self>) {
        let entry = self
            .threads
            .get_mut(self.active)
            .and_then(|thread| thread.settle_question(QuestionOutcome::Declined));
        if let Some(index) = entry {
            self.remeasure_question(self.active, index);
        }
        self.sync_running_registry(cx);
        cx.notify();
    }
}

/// Labels of the chosen answers for the transcript record (option titles when known,
/// otherwise the value or the typed text).
fn answer_labels(
    pending: &PendingElicitation,
    answers: &[(String, Vec<String>)],
) -> Vec<SharedString> {
    answers
        .iter()
        .map(|(name, values)| {
            let field = pending.fields.iter().find(|field| {
                &field.name == name || field.custom_answer.as_deref() == Some(name.as_str())
            });
            let labels: Vec<&str> = values
                .iter()
                .map(|value| {
                    field
                        .and_then(|field| {
                            field.options.iter().find(|option| &option.value == value)
                        })
                        .map(|option| option.title.as_str())
                        .unwrap_or(value.as_str())
                })
                .collect();
            SharedString::from(labels.join(", "))
        })
        .collect()
}
