use super::*;

impl AgentPanel {
    /// If the running trailing entry is Agent/Thinking, return (visible char count, stream identity key). The key is
    /// thread.id + entry index + kind; a change means a different stream, so restart the typewriter.
    pub(crate) fn live_stream_target(&self) -> Option<(usize, SharedString)> {
        let thread = self.threads.get(self.active)?;
        if !thread.running {
            return None;
        }
        let (text, kind_tag) = match thread.entries.last()? {
            Entry::Agent(text) => (text, "agent"),
            Entry::Thinking(text) => (text, "thinking"),
            _ => return None,
        };
        let key = SharedString::from(format!(
            "{}:{}:{kind_tag}",
            thread.id,
            thread.entries.len() - 1
        ));
        Some((text.chars().count(), key))
    }

    /// Sync the typewriter's reveal (how much has been typed) to the current trailing body. With no separate view,
    /// generated text is also drawn via the selectable `push_selectable` path, so the panel holds only the visible tail
    /// (successor to sync_streaming_text, unified 2026-08-26). `animate=false` reveals everything immediately.
    pub(crate) fn sync_live_reveal(&mut self, reset: bool, animate: bool, cx: &mut Context<Self>) {
        let Some((target, key)) = self.live_stream_target() else {
            self.live_key = None;
            return;
        };
        let new_stream = self.live_key.as_ref() != Some(&key);
        self.live_key = Some(key);
        if !animate {
            self.live_reveal = target;
        } else if reset {
            self.live_reveal = 0;
        } else if new_stream {
            // When switching to a tab with a long body, do not retype; only new short entries start from the beginning.
            self.live_reveal = if target <= 256 { 0 } else { target };
        } else {
            self.live_reveal = self.live_reveal.min(target);
        }
        if animate {
            self.ensure_live_ticker(cx);
        }
    }

    /// The typewriter's 40ms clock. Moves reveal toward the tail and notifies the panel. Unlike the old StreamingTextView's
    /// separate clock, it notifies the panel itself, so generated text uses the same selection mechanism as past text.
    /// No duplicate starts, stop when caught up, and reveal everything immediately and stop when the panel is hidden.
    pub(crate) fn ensure_live_ticker(&mut self, cx: &mut Context<Self>) {
        if self.live_ticker {
            return;
        }
        let Some((target, _)) = self.live_stream_target() else {
            return;
        };
        if self.live_reveal >= target {
            return;
        }
        self.live_ticker = true;
        cx.spawn(async move |panel, cx| {
            loop {
                let done = panel
                    .update(cx, |panel, cx| {
                        let Some((target, _)) = panel.live_stream_target() else {
                            return true;
                        };
                        // If the panel was not recently drawn (tab switch or hidden), abort the animation and reveal all.
                        let visible = panel.window_active
                            && panel.live_rendered_at.is_some_and(|at| {
                                at.elapsed() < std::time::Duration::from_millis(750)
                            });
                        if !visible {
                            panel.live_reveal = target;
                            return true;
                        }
                        if panel.live_reveal < target {
                            let remaining = target - panel.live_reveal;
                            // Faster start; even at the tail, 16 chars/40ms (= 400 chars/s), so the UI does not lag ACP arrivals.
                            let step = (remaining / 3).max(16);
                            panel.live_reveal = panel.live_reveal.saturating_add(step).min(target);
                            cx.notify();
                        }
                        panel.live_reveal >= target
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
            }
            panel
                .update(cx, |panel, cx| {
                    panel.live_ticker = false;
                    // If stopping races with the last chunk arrival, restart the animation.
                    if let Some((target, _)) = panel.live_stream_target() {
                        if panel.live_reveal < target {
                            cx.notify();
                        }
                    }
                })
                .ok();
        })
        .detach();
    }

    pub(crate) fn ensure_second_ticker(&mut self, cx: &mut Context<Self>) {
        if self.second_ticker || !self.active_thread_running() || !self.window_active {
            return;
        }
        self.second_ticker = true;
        cx.spawn(async move |panel, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let keep_running = panel
                .update(cx, |panel, cx| {
                    let keep_running = panel.is_visibly_active() && panel.active_thread_running();
                    if keep_running {
                        cx.notify();
                    } else {
                        panel.second_ticker = false;
                    }
                    keep_running
                })
                .unwrap_or(false);
            if !keep_running {
                break;
            }
        })
        .detach();
    }

    /// Make the mascot celebrate right after success. Return to Idle after about 2.4s (generation numbers invalidate old timers).
    /// Play the celebration using only the shared discrete clock; add no independent render loop.
    pub(crate) fn start_celebrate(&mut self, cx: &mut Context<Self>) {
        self.celebrating = true;
        self.celebrate_gen = self.celebrate_gen.wrapping_add(1);
        let generation = self.celebrate_gen;
        cx.spawn(async move |panel, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2400))
                .await;
            panel
                .update(cx, |panel, cx| {
                    if panel.celebrate_gen == generation {
                        panel.celebrating = false;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Run the token count-up interpolation (no duplicate starts). While actively displayed, including during generation,
    /// approach `tokens_used` at 20fps (numbers rise smoothly even with sparse UsageUpdates).
    /// Stop when caught up and restart on the next UsageUpdate (sync immediately when hidden or inactive).
    pub(crate) fn ensure_token_ticker(&mut self, cx: &mut Context<Self>) {
        if self.token_ticker {
            return;
        }
        self.token_ticker = true;
        cx.spawn(async move |panel, cx| {
            loop {
                let done = panel
                    .update(cx, |panel, cx| {
                        if !panel.is_visibly_active() || cx.reduce_motion() {
                            if let Some(thread) = panel.threads.get_mut(panel.active) {
                                thread.tokens_shown = thread.tokens_used as f32;
                            }
                            return true;
                        }
                        let Some(thread) = panel.threads.get_mut(panel.active) else {
                            return true;
                        };
                        let target = thread.tokens_used as f32;
                        let diff = target - thread.tokens_shown;
                        if diff.abs() < 0.75 {
                            thread.tokens_shown = target;
                            cx.notify();
                            return true;
                        }
                        // Exponential easing (fast start, slow convergence) plus a minimum step to reach the target.
                        let step = diff * 0.22;
                        let step = if step.abs() < 1.0 {
                            diff.signum()
                        } else {
                            step
                        };
                        thread.tokens_shown += step;
                        cx.notify();
                        false
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            panel
                .update(cx, |panel, _cx| {
                    panel.token_ticker = false;
                })
                .ok();
        })
        .detach();
    }

    /// Tier 2 transition snapshot (✳ one-line summary, P4): generated by a oneshot right after a Done/Failed transition.
    /// Same mechanism as thread naming (`maybe_auto_name`): **the default agent's CLI**. Unsupported agents or failures
    /// quietly stay at Tier 1 (no UI gap). **The summary does not overwrite state** (it only adds a sentence).
    pub(crate) fn maybe_tier2_summary(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        if !settings::get(cx).tier2_summaries {
            return;
        }
        let Some(thread) = self.threads.get(thread_index) else {
            return;
        };
        // Material = last instruction + tail of final response (for Failed, the error line is the last Agent entry).
        let last_user = thread.entries.iter().rev().find_map(|entry| match entry {
            Entry::User(text) => Some(text.chars().take(300).collect::<String>()),
            _ => None,
        });
        let Some(last_agent) = thread.entries.iter().rev().find_map(|entry| match entry {
            Entry::Agent(text) => {
                let tail: String = text
                    .chars()
                    .rev()
                    .take(1200)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                Some(tail)
            }
            _ => None,
        }) else {
            return; // a turn with no body (tools only, etc.) stays at Tier 1
        };
        let result_line = i18n::t!("agent.summary_input_result", "result" => &last_agent);
        let input = match last_user {
            Some(user) => format!(
                "{}\n\n{result_line}",
                i18n::t!("agent.summary_input", "instruction" => user)
            ),
            None => result_line,
        };
        let Some(cwd) = self.session_cwd(thread_index) else {
            return;
        };
        let host = self.dest_host.clone();
        let Some(template) = default_oneshot_template(cx) else {
            return; // no oneshot template → naturally falls back to Tier 1 only
        };
        let thread_id = thread.id.clone();
        cx.spawn(async move |panel, cx| {
            // No quotes / $ / backticks (sh -c injection; the oneshot_line_on contract).
            let prompt = i18n::t!("agent.summary_prompt");
            let generated = cx
                .background_executor()
                .spawn(async move {
                    project::oneshot_line_on(host.as_ref(), &cwd, &input, &template, &prompt, 60)
                })
                .await;
            let Ok(line) = generated else {
                return; // CLI not installed or failed → keep Tier 1 display (quietly give up)
            };
            let _ = panel.update(cx, |panel, cx| {
                if let Some(index) = panel.thread_index_by_id(&thread_id) {
                    let thread = &mut panel.threads[index];
                    if thread.running {
                        return; // a new turn started while generating was pending → discard the stale summary
                    }
                    let line = SharedString::from(line);
                    thread.tier2 = Some(line.clone());
                    let name = thread.name.clone();
                    cx.emit(PanelEvent::SummaryReady {
                        thread: name,
                        tier2: line,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl AgentPanel {
    /// Roll back to a checkpoint (write the blob's pre-change content back to disk, M12-2).
    /// Writes run in the background (Host is not allowed on the UI thread). The watcher auto-reloads open buffers.
    pub(crate) fn restore_checkpoint(&mut self, checkpoint_id: i64, cx: &mut Context<Self>) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let Some(blobs) = storage::default_blobs_dir() else {
            return;
        };
        let host = self.dest_host.clone();
        cx.spawn(async move |panel, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let files = storage.load_checkpoint(checkpoint_id, &blobs)?;
                    let mut restored = 0usize;
                    for (path, content) in files {
                        match content {
                            Some(content) => {
                                host.write_file(
                                    &path,
                                    content.as_bytes(),
                                    host::WriteCondition::Any,
                                )?;
                                restored += 1;
                            }
                            None => {
                                // Did not exist at checkpoint time = delete on rollback (local only).
                                let _ = std::fs::remove_file(&path);
                                restored += 1;
                            }
                        }
                    }
                    Ok::<usize, anyhow::Error>(restored)
                })
                .await;
            let _ = panel.update(cx, |_panel, cx| {
                match result {
                    Ok(count) => eprintln!("checkpoint restore: wrote back {count} files"),
                    Err(error) => eprintln!("checkpoint restore failed: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fold a turn as failed (push an error line and clear `running`).
    pub(crate) fn fail_turn(&mut self, thread_index: usize, message: &str, cx: &mut Context<Self>) {
        let failed = if let Some(thread) = self.threads.get_mut(thread_index) {
            thread.digest = digest_tail(message).or(thread.digest.take()); // P1 material ③
            thread
                .entries
                .push(Entry::Agent(SharedString::from(i18n::t!(
                    "agent.error_prefix",
                    "message" => message
                ))));
            thread.running = false;
            Some((
                thread.name.clone(),
                SharedString::from(thread.id.clone()),
                thread.color,
                thread.muted,
            ))
        } else {
            None
        };
        if let Some((thread, thread_id, color, muted)) = failed {
            cx.emit(PanelEvent::TurnFailed {
                thread,
                thread_id,
                color,
                message: SharedString::from(message.to_string()),
                muted,
            });
        }
        cx.notify();
    }
}
