use super::*;

impl AgentPanel {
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
}
