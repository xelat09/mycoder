//! idle — **stop agents for unused threads** (a valve to reclaim the idle memory budget).
//!
//! Each agent holds 350–700 MB (measured 2026-09-19: `npm exec` wrapper 48 MB +
//! adapter node 65 MB + claude itself 230–570 MB). Once started, it stays alive until the thread is closed,
//! so in a window with 20 threads left open, compared with mycoder's own 291 MB,
//! agents were holding 7.8 GB.
//!
//! Stopping doesn't lose the conversation — the next send uses `session/load` to resume it (the only cost is
//! a few seconds of delay on the first response). So only **threads that can resume a conversation** may be stopped:
//! those whose agent advertises `loadSession` and whose session id we've recorded.
//!
//! No always-running timer. Arm a one-shot timer when a session starts and when a turn ends;
//! when the grace period expires, stop it if it's still unused (no CPU is used while nothing happens).

use super::*;

impl AgentPanel {
    /// Grace period for this panel (minutes). `0` = never stop. Chat tends to keep many threads open, so it has its own setting.
    fn idle_stop_minutes(&self, cx: &App) -> u64 {
        let settings = settings::get(cx);
        if self.chat_mode {
            settings.chat.idle_stop_minutes
        } else {
            settings.agent_idle_stop_minutes
        }
    }

    /// Scheduled check for when the grace period expires (once when a session starts and once per turn end).
    pub(crate) fn schedule_idle_agent_sweep(&mut self, cx: &mut Context<Self>) {
        let minutes = self.idle_stop_minutes(cx);
        if minutes == 0 {
            return;
        }
        let delay = std::time::Duration::from_secs(minutes * 60 + 5);
        cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(delay).await;
            let _ = panel.update(cx, |panel, cx| panel.stop_idle_agents(cx));
        })
        .detach();
    }

    /// Stop agents of quiet threads past the grace period. Returns how many were stopped.
    ///
    /// Not stopped: running, awaiting approval, awaiting an answer, threads with queued input, threads that can't resume
    /// a conversation (context would be lost), and threads still within their grace period.
    pub fn stop_idle_agents(&mut self, cx: &mut Context<Self>) -> usize {
        let minutes = self.idle_stop_minutes(cx);
        if minutes == 0 {
            return 0;
        }
        let cutoff = now_unix_ms() - (minutes as i64) * 60_000;
        self.stop_agents_quiet_since(cutoff, cx)
    }

    /// Stop an agent for a quiet, resumable thread immediately without waiting for the grace period (the Resources page's
    /// "Stop unused agents", O22). Conditions are the same as [`Self::stop_idle_agents`] except for the grace period.
    pub fn stop_quiet_agents(&mut self, cx: &mut Context<Self>) -> usize {
        self.stop_agents_quiet_since(i64::MAX, cx)
    }

    /// Number of agents that can be stopped right now (running, quiet, and resumable).
    pub fn stoppable_agent_count(&self) -> usize {
        self.threads
            .iter()
            .filter(|thread| thread.command_tx.is_some() && Self::can_stop_agent_of(thread))
            .count()
    }

    /// Whether a thread may be stopped: not running, not awaiting approval or an answer, no queued input and no pending
    /// interrupt, and able to resume its conversation.
    fn can_stop_agent_of(thread: &Thread) -> bool {
        let quiet = matches!(
            thread.activity(),
            ThreadActivity::Idle | ThreadActivity::Done { .. }
        ) && thread.queued_prompts.is_empty()
            && thread.steering.is_none();
        let resumable = thread.session_resumable && thread.acp_session_id.is_some();
        quiet && resumable
    }

    /// Chat: restart a stopped agent as soon as the user starts typing in the composer.
    ///
    /// A restarted Claude fetches the claude.ai connector list (Gmail, etc.) after launch.
    /// If started on send, the first prompt waits until the list is ready (acp_client's `connector_grace`), so
    /// starting it while the user types keeps that wait invisible. Only resumable threads
    /// (returning to the same conversation via `session/load`). Try once per stop (no retries if it fails).
    pub(crate) fn wake_agent_for_typing(&mut self, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        let index = self.active;
        let Some(thread) = self.threads.get(index) else {
            return;
        };
        if thread.command_tx.is_some()
            || thread.running
            || !thread.session_resumable
            || thread.acp_session_id.is_none()
            || self.typing_woken.contains(&thread.id)
        {
            return;
        }
        if self.composer.read(cx).plain_text().trim().is_empty() {
            return;
        }
        self.typing_woken.insert(thread.id.clone());
        let Some(cwd) = self.session_cwd(index) else {
            return;
        };
        // If it can't start, stay silent (a send will surface the reason through the same path).
        let Ok((command_tx, serial, usage_key)) = self.start_session(index, cwd, cx) else {
            return;
        };
        if let Some(thread) = self.threads.get_mut(index) {
            thread.command_tx = Some(command_tx);
            thread.session_serial = serial;
            thread.usage_key = Some(usage_key);
            thread.session_lost = false;
            thread.session_seated = thread.seat.is_some();
        }
        cx.notify();
    }

    /// Stop agents of stoppable threads unused since before `cutoff` (unix ms).
    fn stop_agents_quiet_since(&mut self, cutoff: i64, cx: &mut Context<Self>) -> usize {
        let mut stopped = Vec::new();
        for (index, thread) in self.threads.iter_mut().enumerate() {
            if thread.command_tx.is_some()
                && Self::can_stop_agent_of(thread)
                && thread.last_active_at_ms < cutoff
            {
                thread.command_tx = None;
                // Don't report the end of a session we stopped ourselves as "disconnected" (same as the pre-start folding path).
                thread.session_serial = 0;
                stopped.push(index);
                // The next time the user types, it may be started again.
                self.typing_woken.remove(&thread.id);
            }
        }
        if stopped.is_empty() {
            return 0;
        }
        for index in &stopped {
            self.tidy_chat_dir(*index);
        }
        self.sync_running_registry(cx);
        self.refresh_chat_rows(cx);
        cx.notify();
        stopped.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_for_test(cx: &mut gpui::TestAppContext, label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "mycoder_agent_idle_{label}_{}_{}.json",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::write(
            &path,
            r#"{"onboarded":true,"agent_prewarm":false,"agent_idle_stop_minutes":15}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        path
    }

    /// Make a resumable thread with only a command channel (no real agent started).
    fn live_thread(name: &str, last_active_at_ms: i64) -> Thread {
        let (command_tx, _commands) = mpsc::unbounded::<SessionCommand>();
        let mut thread = Thread::empty(name.to_string(), 0);
        thread.command_tx = Some(command_tx);
        thread.acp_session_id = Some(format!("session-{name}"));
        thread.session_resumable = true;
        thread.last_active_at_ms = last_active_at_ms;
        thread
    }

    #[gpui::test]
    fn only_quiet_resumable_threads_past_the_grace_are_stopped(cx: &mut gpui::TestAppContext) {
        let settings_path = settings_for_test(cx, "rules");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let long_ago = now_unix_ms() - 60 * 60_000;
            let mut running = live_thread("running", long_ago);
            running.running = true;
            let mut queued = live_thread("queued", long_ago);
            queued.queued_prompts.push("next prompt".into());
            let mut cannot_resume = live_thread("no-load-session", long_ago);
            cannot_resume.session_resumable = false;
            let recent = live_thread("recent", now_unix_ms());
            let mut finished = live_thread("finished-unseen", long_ago);
            finished.done = Some(TurnEnd::Completed);
            panel.threads = vec![
                live_thread("quiet", long_ago),
                running,
                queued,
                cannot_resume,
                recent,
                finished,
            ];
            panel.active = 0;

            assert_eq!(panel.stop_idle_agents(cx), 2);
            let alive: Vec<&str> = panel
                .threads
                .iter()
                .filter(|thread| thread.command_tx.is_some())
                .map(|thread| thread.name.as_ref())
                .collect();
            assert_eq!(
                alive,
                vec!["running", "queued", "no-load-session", "recent"],
                "only quiet, resumable threads past the grace period are stopped"
            );
            let quiet = &panel.threads[0];
            assert!(
                !quiet.session_lost,
                "don't report our own stop as disconnected"
            );
            assert_eq!(
                quiet.acp_session_id.as_deref(),
                Some("session-quiet"),
                "keep the id needed to resume the same conversation on the next send"
            );
        });
        let _ = std::fs::remove_file(settings_path);
    }

    /// "Stop now" from the Resources page: doesn't wait for the grace period, but the other conditions are the same (O22).
    #[gpui::test]
    fn quiet_agents_can_be_stopped_now_without_waiting(cx: &mut gpui::TestAppContext) {
        let settings_path = settings_for_test(cx, "now");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let mut running = live_thread("running", now_unix_ms());
            running.running = true;
            let mut cannot_resume = live_thread("no-load-session", now_unix_ms());
            cannot_resume.session_resumable = false;
            panel.threads = vec![
                live_thread("just-used", now_unix_ms()),
                running,
                cannot_resume,
            ];
            panel.active = 0;
            assert_eq!(panel.stoppable_agent_count(), 1);
            assert_eq!(
                panel.stop_quiet_agents(cx),
                1,
                "stop even right after use if quiet"
            );
            assert_eq!(panel.stoppable_agent_count(), 0);
            assert!(
                panel.threads[1].command_tx.is_some(),
                "don't stop a running thread"
            );
            assert!(
                panel.threads[2].command_tx.is_some(),
                "don't stop conversations that can't be resumed"
            );
        });
        std::fs::remove_file(settings_path).ok();
    }

    /// `/compact` is **always** available: after the valve stopped the agent (the next send resumes via `session/load`), while running
    /// (queued and sent when the turn completes, without duplicates), and even for agents that don't report token usage.
    /// It's unavailable only for threads with no conversation to send to (no id and no command channel = never started).
    #[gpui::test]
    fn compact_is_always_available_once_a_conversation_exists(cx: &mut gpui::TestAppContext) {
        let settings_path = settings_for_test(cx, "compact");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let long_ago = now_unix_ms() - 60 * 60_000;
            let quiet = live_thread("quiet", long_ago);
            let mut running = live_thread("running", long_ago);
            running.running = true;
            let mut no_usage = live_thread("no-usage", long_ago);
            no_usage.tokens_used = 0;
            let never_started = Thread::empty("never-started".to_string(), 0);
            panel.threads = vec![quiet, running, no_usage, never_started];
            panel.active = 0;

            assert!(panel.threads[0].can_compact());
            assert_eq!(panel.stop_idle_agents(cx), 2);
            assert!(
                panel.threads[0].command_tx.is_none(),
                "the valve stopped it"
            );
            assert!(
                panel.threads[0].can_compact(),
                "stopping keeps the id, so the next send resumes and /compact stays available"
            );
            assert!(
                panel.threads[2].can_compact(),
                "show it even for agents that don't report usage"
            );
            assert!(
                !panel.threads[3].can_compact(),
                "don't show it for threads with no channel or id (never started)"
            );

            // Pressing while running queues it (same as a composer send). Two presses still yield one.
            panel.active = 1;
            assert!(panel.threads[1].can_compact(), "available while running");
            panel.compact_context(cx);
            panel.compact_context(cx);
            assert_eq!(
                panel.threads[1].queued_prompts,
                vec!["/compact".to_string()],
                "/compact while running is queued until the turn ends, without duplicates"
            );
        });
        std::fs::remove_file(settings_path).ok();
    }

    /// A pre-started session with no sends never gets a turn-end event. Reclaim it with the timer armed at startup
    /// (2026-11-04: without this, 13 sessions lingered for over an hour).
    #[gpui::test]
    fn a_session_that_never_ran_a_turn_is_still_swept(cx: &mut gpui::TestAppContext) {
        let settings_path = settings_for_test(cx, "never-used");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.threads = vec![live_thread("prewarmed", 0)];
            panel.active = 0;
            panel.on_event(
                0,
                AgentEvent::SessionStarted {
                    session_id: "session-prewarmed".into(),
                    resumed: false,
                    resumable: true,
                    steerable: false,
                },
                cx,
            );
            // The clock is virtual, so only move the wall-clock "last used" timestamp outside the grace period.
            panel.threads[0].last_active_at_ms = 0;
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(15 * 60 + 6));
        cx.run_until_parked();
        panel.update(cx, |panel, _cx| {
            assert!(
                panel.threads[0].command_tx.is_none(),
                "stop when the grace period expires even without a turn"
            );
        });
        std::fs::remove_file(settings_path).ok();
    }

    /// A blank thread folded away after pre-start shouldn't say "couldn't resume" in the next session.
    #[gpui::test]
    fn a_blank_thread_is_not_told_it_lost_a_conversation(cx: &mut gpui::TestAppContext) {
        let settings_path = settings_for_test(cx, "blank-note");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.threads = vec![live_thread("blank", 0)];
            panel.active = 0;
            panel.on_event(
                0,
                AgentEvent::SessionStarted {
                    session_id: "session-new".into(),
                    resumed: false,
                    resumable: true,
                    steerable: false,
                },
                cx,
            );
            assert!(panel.threads[0].session_note.is_none());
        });
        std::fs::remove_file(settings_path).ok();
    }

    #[gpui::test]
    fn zero_minutes_turns_the_valve_off(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder_agent_idle_off_{}_{}.json",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::write(&path, r#"{"onboarded":true,"agent_idle_stop_minutes":0}"#).unwrap();
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.threads = vec![live_thread("quiet", 0)];
            panel.active = 0;
            assert_eq!(panel.stop_idle_agents(cx), 0);
            assert!(panel.threads[0].command_tx.is_some());
        });
        let _ = std::fs::remove_file(path);
    }
}
