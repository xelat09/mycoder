use super::*;

impl AgentPanel {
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
}
