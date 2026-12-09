use super::*;

impl AgentPanel {
    /// Dev only: inject a rate-limit notice into the current thread (`MYCODER_USAGE_PROBE`, O11 offscreen check).
    /// Passes through the same `on_event` as production (including accumulation and statusbar redraw). `near` = value near the limit /
    /// `blocked` = value after hitting the limit / anything else = a normal value.
    #[cfg(debug_assertions)]
    pub fn debug_seed_rate_limits(&mut self, variant: &str, cx: &mut Context<Self>) {
        use acp_client::usage::{LimitStatus, LimitWindow, RateLimits, WindowUsage};
        let now_secs = now_unix_ms() / 1000;
        let (status, five_hour, weekly, opus) = match variant {
            "near" => (LimitStatus::Warning, 86.0, 41.0, 83.0),
            "blocked" => (LimitStatus::Rejected, 100.0, 64.0, 70.0),
            _ => (LimitStatus::Allowed, 42.0, 18.0, 12.0),
        };
        let window = |window: LimitWindow, percent: f64, seconds: i64| WindowUsage {
            window,
            used_percent: Some(percent),
            resets_at: Some(now_secs + seconds),
        };
        let active = self.active;
        self.on_event(
            active,
            AgentEvent::RateLimits(RateLimits {
                status: Some(status),
                windows: vec![
                    window(LimitWindow::FiveHour, five_hour, 2 * 3_600 + 13 * 60),
                    window(LimitWindow::Weekly, weekly, 4 * 86_400 + 3 * 3_600),
                    window(
                        LimitWindow::Named("seven_day_opus".into()),
                        opus,
                        4 * 86_400 + 3 * 3_600,
                    ),
                ],
            }),
            cx,
        );
    }

    /// Dev only: open composer `/` completion (`MYCODER_SLASH_PROBE`, O2 offscreen check).
    /// Put `text` into the composer and focus it. If `fake`, preload a dummy command list
    /// (to check rendering without a real agent; otherwise use the real list from the prewarmed session).
    #[cfg(debug_assertions)]
    pub fn debug_slash_probe(
        &mut self,
        text: &str,
        fake: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if fake {
            let command =
                |name: &str, description: &str, hint: Option<&str>| acp_client::SlashCommand {
                    name: name.to_string(),
                    description: description.to_string(),
                    hint: hint.map(str::to_string),
                };
            let commands = vec![
                command(
                    "compact",
                    "Clear conversation history but keep a summary in context",
                    Some("<optional custom summarization instructions>"),
                ),
                command("context", "Visualize current context usage", None),
                command("cost", "Show the total cost and duration", None),
                command(
                    "review",
                    "Review a pull request",
                    Some("optional review instructions"),
                ),
                command(
                    "mcp:github:pr",
                    "Create a pull request from the current branch (MCP)",
                    Some("title"),
                ),
                command("init", "Initialize a new CLAUDE.md file", None),
            ];
            let active = self.active;
            self.on_event(active, AgentEvent::Commands(commands), cx);
        }
        self.composer
            .update(cx, |composer, cx| composer.set_plain_text(text, cx));
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Dev only: open the rename modal without focus (offscreen screenshot check, #4).
    #[cfg(debug_assertions)]
    pub fn debug_start_rename(&mut self, cx: &mut Context<Self>) {
        let index = self.active;
        if index >= self.threads.len() {
            return;
        }
        let color = self.threads[index].color;
        let name = self.threads[index].name.clone();
        let editor = cx.new(|cx| {
            let mut view = EditorView::plain(self.theme.clone(), color, true, cx);
            view.set_plain_text(name.as_ref(), cx);
            view
        });
        self.renaming = Some((index, editor));
        cx.notify();
    }

    /// Dev only: seed several threads with each state (Working/Blocked/Done/interrupted Done) (to check
    /// tabs, List, beacon, footer, rail, and ⌘O state display in one shot offscreen, #).
    #[cfg(debug_assertions)]
    /// Dev only: Control tab acceptance scenario (P3, `MYCODER_CONTROL_PROBE`). Seed a Task panel (one thread) with
    /// representative Working/Blocked/Done/Failed/Idle states plus digest material.
    #[cfg(debug_assertions)]
    pub fn debug_set_state(&mut self, style: u8, cx: &mut Context<Self>) {
        use std::time::{Duration, Instant};
        let Some(thread) = self.threads.get_mut(0) else {
            return;
        };
        match style {
            0 => {
                // Working: live digest (running tool + in-progress plan), elapsed 12 minutes.
                thread.running = true;
                thread.turn_started_at = Instant::now().checked_sub(Duration::from_secs(12 * 60));
                thread.tokens_used = 42_100;
                thread.tokens_shown = 42_100.0;
                thread.entries.push(Entry::Step {
                    id: None,
                    tool: "Bash(cargo test -p mycoder)".into(),
                    args: SharedString::default(),
                    result: None,
                    result_lines: 0,
                    diffs: Vec::new(),
                    parent: None,
                });
                thread.plan = vec![
                    PlanItem {
                        content: "Review the design".into(),
                        status: PlanStatus::Completed,
                    },
                    PlanItem {
                        content: "Implement".into(),
                        status: PlanStatus::Completed,
                    },
                    PlanItem {
                        content: "Fix tests".into(),
                        status: PlanStatus::InProgress,
                    },
                    PlanItem {
                        content: "Update docs".into(),
                        status: PlanStatus::Pending,
                    },
                    PlanItem {
                        content: "Verify screenshots".into(),
                        status: PlanStatus::Pending,
                    },
                ];
            }
            1 => {
                // Blocked: approval card waiting 45 seconds (respond can dangle; render-check only).
                let (respond, _rx) = mpsc::unbounded();
                let title = SharedString::from("shell: May I run cargo publish?");
                thread.digest = Some(title.clone());
                thread.running = true;
                thread.turn_started_at = Instant::now().checked_sub(Duration::from_secs(70));
                thread.tokens_used = 8_400;
                thread.tokens_shown = 8_400.0;
                thread.pending_permission = Some(PendingPermission {
                    remote_id: new_thread_id(),
                    title,
                    diffs: Vec::new(),
                    // Demo value to capture verification of verbatim arguments for tools without a diff (tool poisoning defense).
                    raw_input: Some(SharedString::from(
                        "{\n  \"command\": \"cargo publish\",\n  \"cwd\": \"/Users/daichi/Work/experience/mycoder\"\n}",
                    )),
                    options: vec![
                        PermissionChoice {
                            label: "Allow".into(),
                            kind: PermissionKind::Allow,
                        },
                        PermissionChoice {
                            label: "Always allow".into(),
                            kind: PermissionKind::AllowAlways,
                        },
                        PermissionChoice {
                            label: "Deny".into(),
                            kind: PermissionKind::Reject,
                        },
                    ],
                    respond,
                    since: Instant::now()
                        .checked_sub(Duration::from_secs(45))
                        .unwrap_or_else(Instant::now),
                    chat_grantable: Vec::new(),
                });
            }
            2 => {
                thread.done = Some(TurnEnd::Completed);
                thread.digest = Some(
                    "Rewrote the hero section in both ja/en and completed screenshot verification."
                        .into(),
                );
                thread.tier2 =
                    Some("Updated the LP hero section in ja/en and kept radar clean".into());
                thread.tokens_used = 12_000;
                thread.tokens_shown = 12_000.0;
            }
            3 => {
                thread.done = Some(TurnEnd::Interrupted);
                thread.digest = Some("cargo check failed (2) — notify 8.2 API changes".into());
                thread.tier2 =
                    Some("cargo check has 2 failures due to breaking changes in notify 8.2".into());
                thread.tokens_used = 5_100;
                thread.tokens_shown = 5_100.0;
            }
            _ => {}
        }
        self.sync_running_registry(cx);
        cx.notify();
    }

    /// Dev only: deliver one question with choices to the active thread (O12: waiting-question notification, Action Required,
    /// toast capture, workspace tests). Passes through the same `on_event` as a real `ElicitationRequest`.
    /// The answer is not returned anywhere.
    pub fn debug_ask_question(&mut self, cx: &mut Context<Self>) {
        let (respond, _answers) = mpsc::unbounded();
        let choice = |title: &str| acp_client::ElicitationChoice {
            value: title.to_string(),
            title: title.to_string(),
            description: None,
        };
        let field = acp_client::ElicitationField {
            name: "question_0".to_string(),
            label: "Approach".to_string(),
            options: vec![choice("Go with ropey"), choice("Go with sum-tree")],
            multi: false,
            custom_answer: Some("question_0_custom".to_string()),
        };
        self.on_event(
            self.active,
            AgentEvent::ElicitationRequest {
                message: "Which should we use for the buffer?".to_string(),
                fields: vec![field],
                respond,
            },
            cx,
        );
    }

    /// Dev only: deliver one Allow/Deny permission request to the active thread (workspace tests, checking that the Captain's
    /// recommendation attaches only to this request). It uses the same `on_event` as a real `PermissionRequest`, so
    /// the transition to Blocked and `PanelEvent::PermissionWaiting` happen via the real path. Returns the receiver for the chosen index.
    pub fn debug_request_permission(
        &mut self,
        title: &str,
        cx: &mut Context<Self>,
    ) -> mpsc::UnboundedReceiver<usize> {
        let (respond, answers) = mpsc::unbounded();
        self.on_event(
            self.active,
            AgentEvent::PermissionRequest {
                title: title.to_string(),
                kind: Some(acp_client::ToolCallKind::Execute),
                paths: Vec::new(),
                diffs: Vec::new(),
                raw_input: None,
                options: vec![
                    PermissionChoice {
                        label: "Allow".into(),
                        kind: PermissionKind::Allow,
                    },
                    PermissionChoice {
                        label: "Deny".into(),
                        kind: PermissionKind::Reject,
                    },
                ],
                tool_call_id: String::new(),
                mcp_tool: false,
                respond,
            },
            cx,
        );
        answers
    }

    pub fn debug_set_activities(&mut self, cx: &mut Context<Self>) {
        for (index, thread) in self.threads.iter_mut().enumerate() {
            thread.running = false;
            thread.done = None;
            thread.pending_permission = None;
            match index % 4 {
                0 => {
                    // Working: digest is composed from live material (latest tool + in-progress plan) (P1).
                    thread.running = true;
                    thread.turn_started_at = Some(std::time::Instant::now());
                    thread.entries.push(Entry::Step {
                        id: None,
                        tool: "Bash cargo test -p mycoder".into(),
                        args: SharedString::default(),
                        result: None,
                        result_lines: 0,
                        diffs: Vec::new(),
                        parent: None,
                    });
                    thread.plan = vec![
                        PlanItem {
                            content: "Review the design".into(),
                            status: PlanStatus::Completed,
                        },
                        PlanItem {
                            content: "Fix tests".into(),
                            status: PlanStatus::InProgress,
                        },
                        PlanItem {
                            content: "Update docs".into(),
                            status: PlanStatus::Pending,
                        },
                    ];
                }
                1 => {
                    let (respond, _rx) = mpsc::unbounded(); // Blocked (awaiting approval)
                    let title = SharedString::from("Allow writing to workspace.rs?");
                    thread.digest = Some(title.clone()); // same material as the real path (on_event) ①
                    thread.pending_permission = Some(PendingPermission {
                        remote_id: new_thread_id(),
                        title,
                        diffs: Vec::new(),
                        raw_input: None,
                        options: Vec::new(),
                        respond,
                        since: std::time::Instant::now(),
                        chat_grantable: Vec::new(),
                    });
                }
                2 => {
                    thread.done = Some(TurnEnd::Completed); // Done (unconfirmed)
                    thread.digest =
                        Some("All 21 tests green. Next up: the P2 persistent news feed.".into());
                }
                _ => {
                    thread.done = Some(TurnEnd::Interrupted); // Done (interrupted)
                    thread.digest = Some("Error: connection was closed (exit 1)".into());
                }
            }
        }
        self.sync_running_registry(cx); // reflect in the rail/footer/⌘O rollup
        cx.notify();
    }
}
