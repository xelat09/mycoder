//! Keyboard focus for the pending question: one focus target for the card plus the option or
//! Other input it points at. A question has no default selection, so a stray Enter never
//! answers something the human did not read.

use super::*;

/// One keyboard stop inside a pending question, in reading order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuestionTarget {
    /// A choice of the field at `field`.
    Option { field: usize, option: usize },
    /// The free-text Other input of the field at `field`.
    Custom { field: usize },
    /// The Submit action (reachable once every field is answered).
    Submit,
}

/// Focus state of one pending question (kept with it, so several threads can each hold one).
pub(crate) struct QuestionFocus {
    /// Focus target of the card (a tab stop, created when the question arrives).
    pub(crate) handle: FocusHandle,
    /// Current stop, `None` until the first arrow/Tab.
    pub(crate) target: Option<QuestionTarget>,
}

impl QuestionFocus {
    pub(crate) fn new(cx: &mut Context<AgentPanel>) -> Self {
        Self {
            handle: cx.focus_handle().tab_stop(true),
            target: None,
        }
    }
}

impl PendingElicitation {
    /// Every keyboard stop of this question in reading order: each field's options, then its
    /// Other input (if the agent sent one).
    pub(crate) fn targets(&self) -> Vec<QuestionTarget> {
        let mut targets = Vec::new();
        for (field_index, field) in self.fields.iter().enumerate() {
            for option_index in 0..field.options.len() {
                targets.push(QuestionTarget::Option {
                    field: field_index,
                    option: option_index,
                });
            }
            if self.custom_inputs.contains_key(&field.name) {
                targets.push(QuestionTarget::Custom { field: field_index });
            }
        }
        if self.answers().is_some() {
            targets.push(QuestionTarget::Submit);
        }
        targets
    }

    /// The current stop, dropped when the fields it pointed at are gone.
    pub(crate) fn current_target(&self) -> Option<QuestionTarget> {
        self.focus
            .target
            .filter(|target| self.targets().contains(target))
    }

    /// Move the stop by `delta`; `wrap` is for Tab (wraps around), arrows clamp instead.
    pub(crate) fn move_target(&mut self, delta: isize, wrap: bool) {
        let targets = self.targets();
        if targets.is_empty() {
            self.focus.target = None;
            return;
        }
        let position = self
            .current_target()
            .and_then(|target| targets.iter().position(|candidate| *candidate == target));
        let next = match position {
            Some(position) if wrap => {
                (position as isize + delta).rem_euclid(targets.len() as isize) as usize
            }
            Some(position) => {
                (position as isize + delta).clamp(0, targets.len() as isize - 1) as usize
            }
            None if delta < 0 => targets.len() - 1,
            None => 0,
        };
        self.focus.target = Some(targets[next]);
    }

    /// Field name and option value at a keyboard stop, for activating it.
    pub(crate) fn option_choice(&self, field: usize, option: usize) -> Option<(String, String)> {
        let field = self.fields.get(field)?;
        let option = field.options.get(option)?;
        Some((field.name.clone(), option.value.clone()))
    }
}
