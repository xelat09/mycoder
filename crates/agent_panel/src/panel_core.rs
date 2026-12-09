use super::*;

impl AgentPanel {
    pub(crate) fn is_visibly_active(&self) -> bool {
        self.window_active
            && self
                .last_rendered_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(1500))
    }

    /// Sound a notification that a turn finished successfully. Play **only when this panel is not visible**
    /// (no sound for what you are watching; it is for noticing completion in a background window or another app, P2).
    ///
    /// Using [`Self::is_visibly_active`] for the "visible" check is the key point. `window_active` is
    /// updated only in render, so a **panel not on screen** (Fleet's extra agents,
    /// Task cells, hidden chat surfaces, inactive project spaces) keeps a stale value and is mistakenly treated as "visible",
    /// staying silent forever (hit on 2026-09-18 as "no completion sound with Codex"). Checking render freshness
    /// makes an undrawn panel count as unseen, so the sound plays correctly.
    /// Do not play for muted threads.
    pub(crate) fn ring_done(&self, thread_index: usize, cx: &App) {
        if self.wants_done_sound(thread_index) {
            let settings = settings::get(cx);
            sound::play(
                sound::Cue::Done,
                &settings.sound_done,
                settings.sound_volume,
            );
        }
    }

    /// Whether to play the completion sound. Like [`Self::wants_waiting_sound`], only the decision is separated
    /// (so tests can check the condition without producing sound).
    pub(crate) fn wants_done_sound(&self, thread_index: usize) -> bool {
        let muted = self
            .threads
            .get(thread_index)
            .is_some_and(|thread| thread.muted);
        !self.is_visibly_active() && !muted
    }

    /// Sound a notification that we stopped waiting for input (approval or question). Play **only when not visible**, i.e.
    /// when in another window or viewing a different thread in the same window. No signal is needed for what you are watching.
    /// Broader than the completion sound (which only checks panel visibility) because Blocked is **our turn to act**,
    /// so the worst case is being stuck in a background tab without noticing (the original pain point in `docs/BACKGROUND.md`).
    /// Do not play for muted threads. Requests passed through by auto-allow do not block, so they are excluded.
    pub(crate) fn ring_waiting(&self, thread_index: usize, cx: &App) {
        if self.wants_waiting_sound(thread_index) {
            let settings = settings::get(cx);
            sound::play(
                sound::Cue::Waiting,
                &settings.sound_waiting,
                settings.sound_volume,
            );
        }
    }

    /// Whether to play the waiting-input sound. Only the decision is separated (so tests can check it without sound).
    pub(crate) fn wants_waiting_sound(&self, thread_index: usize) -> bool {
        let seen = self.is_visibly_active() && self.active == thread_index;
        let blocked = self.threads.get(thread_index).is_some_and(|thread| {
            !thread.muted
                && (thread.pending_permission.is_some() || thread.pending_elicitation.is_some())
        });
        !seen && blocked
    }

    pub fn new(theme: Theme, cx: &mut Context<Self>) -> Self {
        let panel_id = cx.entity_id();
        cx.on_release(move |panel, cx| {
            // Do not leave `!` commands running (window closed or panel gone).
            panel.stop_all_shell_runs();
            let registry = cx.default_global::<RunningRegistry>();
            registry.1.remove(&panel_id);
            registry.rebuild();
        })
        .detach();
        // Also stop `!` commands on shutdown (children run in their own process group, so they survive
        // mycoder exiting). Set the stop flag and wait briefly for the runner to send SIGTERM.
        // The subscription is owned by the panel (removed when the panel is gone).
        let stop_shell_on_quit = cx.on_app_quit(|panel, cx| {
            let waiting = panel.stop_all_shell_runs();
            let timer = waiting.then(|| {
                cx.background_executor()
                    .timer(shell::SHELL_STOP_ON_QUIT_WAIT)
            });
            async move {
                if let Some(timer) = timer {
                    timer.await;
                }
            }
        });
        // Read settings from global (settings.json is the source of truth); observe live-reload / CLI / MCP changes.
        let submit_on_enter = settings::get(cx).submit_on_enter;
        let composer =
            cx.new(|cx| EditorView::plain(theme.clone(), thread_color(0), submit_on_enter, cx));
        let mascot = cx.new(|_cx| MascotView::new(64.0));
        let composer_spinner = cx.new(|_cx| BrailleSpinnerView::new(9.0, thread_color(0)));
        let transcript_spinner = cx.new(|_cx| BrailleSpinnerView::new(8.0, thread_color(0)));
        // Receive the composer's Enter-to-send request (not emitted during IME composition) and submit.
        cx.subscribe(&composer, |panel, _composer, event, cx| match event {
            ComposerEvent::Submit => panel.submit(cx),
            // Wrapped line count changed (typing or panel resize) → recompute the auto-grow height.
            ComposerEvent::ContentHeightChanged => cx.notify(),
        })
        .detach();
        // Re-read `/` completion state whenever body/IME state changes (O2): typing, Backspace, paste,
        // undo, or swapping drafts on tab switch all notify the composer, so a single hook here catches them.
        // Also called on blinking notifications, but does nothing if the state is unchanged (no extra redraws).
        cx.observe(&composer, |panel, _composer, cx| {
            panel.refresh_slash_state(cx)
        })
        .detach();
        // Show file candidates after typing `@` (like `/` completion: typing, IME, deletion, or caret movement
        // by click all notify the composer, so decide open/closed here).
        cx.observe(&composer, |panel, _composer, cx| {
            panel.refresh_mention_state(cx)
        })
        .detach();
        // Create the ＋context picker when opened (the same ui::Picker as ⌘P, see toggle_context_menu below).
        // Chat: restart a stopped agent as soon as the user starts typing (it will be ready by send time).
        cx.observe(&composer, |panel, _composer, cx| {
            panel.wake_agent_for_typing(cx)
        })
        .detach();
        // Image paste (screenshot) → add as an attachment and send as an image block in the next message.
        cx.subscribe(
            &composer,
            |panel, _composer, image: &editor_view::PastedImage, cx| {
                // Do not reuse a path that became an attachment as a paste (failure is reported inside).
                panel.attach_pasted_image(image, cx);
            },
        )
        .detach();
        // Follow setting changes (UI toggle, manual edit, CLI, or MCP) and reflect them in the composer.
        cx.observe_global::<settings::SettingsGlobal>(|panel, cx| {
            let settings = settings::get(cx);
            let font_sizes = settings.agent_font_sizes();
            if panel.transcript_font_sizes != font_sizes {
                panel.transcript_font_sizes = font_sizes;
                // Re-measure text wrapping and item heights. Preserve conversation body and selection.
                *panel.styled_text_cache.borrow_mut() = StyledTextEntityCache::default();
                panel.transcript_regions.borrow_mut().clear();
                panel
                    .transcript_list
                    .remeasure_items(0..panel.transcript_list.item_count());
                cx.notify();
            }
            let submit_on_enter = settings.submit_on_enter;
            if submit_on_enter != panel.submit_on_enter {
                panel.submit_on_enter = submit_on_enter;
                panel.composer.update(cx, |composer, cx| {
                    composer.set_submit_on_enter(submit_on_enter, cx)
                });
                cx.notify();
            }
            // When connection/auth environment changes, relaunch unused prewarms with the current settings (issue #38 H3).
            panel.retire_stale_prewarms(cx);
            // Right after enabling or installing an agent, connect the viewed tab first so the pill list appears. If already
            // connected or already attempted, it is skipped, so unrelated setting changes do nothing.
            panel.schedule_prewarm(cx);
        })
        .detach();
        // Dev only: with MYCODER_AGENT_START_PROBE=<agent name>, set the current thread to that agent and
        // launch only a session (**no prompt sent**, up to initialize → session/new). Check startup of added agents
        // (including binary deployment) offscreen. Only the first panel picks this up.
        #[cfg(debug_assertions)]
        {
            static START_PROBE_CLAIMED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if let Ok(agent) = std::env::var("MYCODER_AGENT_START_PROBE") {
                if !agent.trim().is_empty()
                    && !START_PROBE_CLAIMED.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    cx.spawn(async move |panel, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(800))
                            .await;
                        let started = panel
                            .update(cx, |panel, cx| panel.debug_start_session(agent.trim(), cx));
                        if let Err(error) = started {
                            eprintln!("MYCODER_AGENT_START_PROBE: no panel: {error:#}");
                        }
                    })
                    .detach();
                }
            }
        }
        // Dev only: with MYCODER_AGENT_SELECT_PROBE=<agent name>, use the same path as selecting the agent pill below
        // (`select_option`) to change the current thread's agent and leave the model menu open.
        // **No send.** Verify offscreen that the prewarm right after selection fills the model list.
        #[cfg(debug_assertions)]
        {
            static SELECT_PROBE_CLAIMED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if let Ok(agent) = std::env::var("MYCODER_AGENT_SELECT_PROBE") {
                if !agent.trim().is_empty()
                    && !SELECT_PROBE_CLAIMED.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    cx.spawn(async move |panel, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(800))
                            .await;
                        let selected = panel.update(cx, |panel, cx| {
                            let agent = SharedString::from(agent.trim().to_string());
                            panel.select_option(Selector::Agent, agent, cx);
                            panel.open_menu = Some(Selector::Model);
                            cx.notify();
                        });
                        if let Err(error) = selected {
                            eprintln!("MYCODER_AGENT_SELECT_PROBE: no panel: {error:#}");
                        }
                    })
                    .detach();
                }
            }
        }
        // Dev only: if MYCODER_ACP_PROBE is set, wait briefly then auto-send to an empty thread (self-check of real streaming).
        // **Only the first panel created** picks this up (with multiple rail slots it would fire on all panels,
        // launching claude sessions in parallel — five actually ran during LP footage capture on 2026-08-27).
        static ACP_PROBE_CLAIMED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if let Ok(probe) = std::env::var("MYCODER_ACP_PROBE") {
            if !probe.trim().is_empty()
                && !ACP_PROBE_CLAIMED.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                cx.spawn(async move |panel, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    panel
                        .update(cx, |panel, cx| {
                            panel.switch_thread(1, cx); // switch to the empty thread with no seed (response is visible at the top)
                            panel.send_prompt_text(probe, cx);
                            // Dev only: with MYCODER_OPEN_MENU=model|effort|mode|agent, open the selector for capture
                            // (redraws when advertised settings arrive, showing the real choices).
                            if let Ok(which) = std::env::var("MYCODER_OPEN_MENU") {
                                let selector = match which.trim() {
                                    "model" => Some(Selector::Model),
                                    "effort" => Some(Selector::Effort),
                                    "mode" => Some(Selector::Mode),
                                    "agent" => Some(Selector::Agent),
                                    _ => None,
                                };
                                if let Some(selector) = selector {
                                    panel.open_menu = Some(selector);
                                }
                            }
                        })
                        .ok();
                })
                .detach();
            }
        }
        // Dev only: with MYCODER_TRANSCRIPT_SEL_PROBE=1, inject a transcript selection (M13 render + copy check).
        if std::env::var("MYCODER_TRANSCRIPT_SEL_PROBE").is_ok_and(|value| value == "1") {
            cx.spawn(async move |panel, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1200))
                    .await;
                panel
                    .update(cx, |panel, cx| {
                        panel.transcript_selection = Some(TranscriptSelection {
                            start: TranscriptPoint {
                                region: RegionId { item: 0, sub: 0 },
                                offset: 3,
                            },
                            end: TranscriptPoint {
                                region: RegionId { item: 4, sub: 0 },
                                offset: 9,
                            },
                            selecting: false,
                        });
                        cx.notify();
                    })
                    .ok();
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(800))
                    .await;
                panel
                    .update(cx, |panel, _cx| match panel.transcript_selected_text() {
                        Some(text) => eprintln!("TRANSCRIPT_SEL({} bytes):\n{text}", text.len()),
                        None => eprintln!("TRANSCRIPT_SEL: none"),
                    })
                    .ok();
            })
            .detach();
        }
        // Dev only: with MYCODER_COMPOSER_PROBE="<text>", inject a draft into the composer (check wrapping etc.).
        if let Ok(text) = std::env::var("MYCODER_COMPOSER_PROBE") {
            if !text.is_empty() {
                composer.update(cx, |composer, cx| composer.set_plain_text(&text, cx));
            }
        }
        // Dev only: with MYCODER_PLAN_PROBE=1, inject an execution plan directly (M12-9 persistent checklist render check;
        // verify offscreen that all three states ●/☒/☐ appear without launching a real ACP).
        if std::env::var("MYCODER_PLAN_PROBE").is_ok_and(|value| value == "1") {
            cx.spawn(async move |panel, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(400))
                    .await;
                panel
                    .update(cx, |panel, cx| {
                        let active = panel.active;
                        let items = vec![
                            PlanItem {
                                content: "Investigate the design of the text crate".into(),
                                status: PlanStatus::Completed,
                            },
                            PlanItem {
                                content: "Decide how to split the Buffer trait".into(),
                                status: PlanStatus::InProgress,
                            },
                            PlanItem {
                                content: "Estimate the rope migration".into(),
                                status: PlanStatus::Pending,
                            },
                        ];
                        panel.on_event(active, AgentEvent::Plan(items), cx);
                    })
                    .ok();
            })
            .detach();
        }
        // Dev only: with MYCODER_GOAL_PROBE=1, inject a goal (`/goal`) directly (check the one-line composer display
        // of O2, offscreen without a real agent).
        #[cfg(debug_assertions)]
        if std::env::var("MYCODER_GOAL_PROBE").is_ok_and(|value| value == "1") {
            cx.spawn(async move |panel, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(400))
                    .await;
                if let Err(error) = panel.update(cx, |panel, cx| {
                    let active = panel.active;
                    let goal = acp_client::AgentGoal {
                        objective: "Make all cargo test --workspace tests green and fix failing tests one by one"
                            .into(),
                        status: acp_client::GoalStatus::Active,
                    };
                    panel.on_event(active, AgentEvent::GoalChanged(Some(goal)), cx);
                }) {
                    eprintln!("MYCODER_GOAL_PROBE: no panel: {error:#}");
                }
            })
            .detach();
        }
        // Dev only: with MYCODER_QUEUE_PROBE=steer|steering|interrupt|injected, queue a prompt on a working thread
        // for capture (UI-SPEC §6 queued prompts, no real agent). `steering` is a steering message awaiting a response;
        // `injected` shows the transcript after the steering was accepted (passes through the real `Steered` path).
        #[cfg(debug_assertions)]
        if let Ok(mode) = std::env::var("MYCODER_QUEUE_PROBE") {
            cx.spawn(async move |panel, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(400))
                    .await;
                if let Err(error) = panel.update(cx, |panel, cx| panel.seed_queue_probe(&mode, cx))
                {
                    eprintln!("MYCODER_QUEUE_PROBE: no panel: {error:#}");
                }
            })
            .detach();
        }
        // Normal startup begins with one empty thread (do not seed a demo transcript for each new project).
        // Offscreen verification probes assume mock content and multiple tabs, so use M4-era seeds only then.
        // Apply the default agent plus the previous model/thinking effort so it opens "ready to use".
        let mut threads = if demo_threads_requested() {
            seed_threads()
        } else {
            vec![Thread::empty(default_thread_name(0), 0)]
        };
        for thread in &mut threads {
            apply_thread_defaults(thread, cx);
        }
        // Dev only: verify rendering of Claude Code's huge `cat > file <<EOF` title using the real conversion path.
        // With `expanded`, open the body to also check extension-based syntax coloring.
        let mut expanded_args = std::collections::HashSet::new();
        if let Ok(mode) = std::env::var("MYCODER_HEREDOC_PROBE") {
            if let Some(thread) = threads.first_mut() {
                let command = r#"cd /tmp/project; cat > src/tinyvc/data/acoustic_dataset.py <<'PYEOF'
"""Stage B dataset: frame-aligned crops."""

from pathlib import Path

import numpy as np
import soundfile as sf
import torch
from torch.utils.data import DataLoader, Dataset

class AcousticDataset(Dataset):
    """Load aligned source and target audio."""
PYEOF"#;
                let entry_index = thread.entries.len();
                thread.entries.push(build_step_entry(ToolCallInfo {
                    id: "heredoc-probe".to_string(),
                    title: Some(command.to_string()),
                    kind: Some(acp_client::ToolCallKind::Execute),
                    locations: Vec::new(),
                    diffs: Vec::new(),
                    output: None,
                    completed: Some(true),
                    parent: None,
                }));
                if mode == "expanded" {
                    expanded_args.insert((thread.id.clone(), entry_index));
                }
            }
        }
        // Dev only: push subagent steps (O17) using the real assembly path and capture the collapse under the parent.
        // `MYCODER_SUBAGENT_PROBE=collapsed|expanded`.
        let mut expanded_subagents = std::collections::HashSet::new();
        if let Ok(mode) = std::env::var("MYCODER_SUBAGENT_PROBE") {
            if let Some(thread) = threads.first_mut() {
                let step = |id: &str, title: &str, output: Option<&str>, parent: Option<&str>| {
                    build_step_entry(ToolCallInfo {
                        id: id.to_string(),
                        title: Some(title.to_string()),
                        kind: None,
                        locations: Vec::new(),
                        diffs: Vec::new(),
                        output: output.map(str::to_string),
                        completed: Some(true),
                        parent: parent.map(str::to_string),
                    })
                };
                let parent_index = thread.entries.len();
                thread.entries.push(step(
                    "subagent-probe",
                    "Investigate the Task buffer implementation",
                    Some("Summarized three differences between ropey's Rope and sum-tree"),
                    None,
                ));
                for (id, title) in [
                    ("subagent-probe-1", "Read crates/editor_core/src/buffer.rs"),
                    ("subagent-probe-2", "Grep \"impl Buffer\" crates/"),
                    ("subagent-probe-3", "Bash cargo test -p editor_core"),
                ] {
                    thread
                        .entries
                        .push(step(id, title, None, Some("subagent-probe")));
                }
                if mode == "expanded" {
                    expanded_subagents.insert((thread.id.clone(), parent_index));
                }
            }
        }
        // Dev only: with MYCODER_TABS_PROBE=<n>, pad tabs up to n to verify horizontal scrolling (overflow behavior).
        if let Ok(count) = std::env::var("MYCODER_TABS_PROBE") {
            if let Ok(count) = count.trim().parse::<usize>() {
                while threads.len() < count {
                    let index = threads.len();
                    let mut thread = Thread::empty(default_thread_name(index), index);
                    apply_thread_defaults(&mut thread, cx);
                    threads.push(thread);
                }
            }
        }
        // Initial view shows the tail (latest) to prevent regressions from the M13 scroll work.
        // Dev only: MYCODER_SCROLL_TOP keeps the top (for visual capture of the transcript top, Thinking, etc.).
        let initial_item_count = threads.first().map_or(1, |thread| thread.entries.len());
        let transcript_list = ListState::new(initial_item_count, ListAlignment::Top, px(800.));
        transcript_list.set_follow_mode(FollowMode::Tail);
        if std::env::var_os("MYCODER_SCROLL_TOP").is_none() {
            transcript_list.scroll_to_end();
        }
        let syntax_cache = Rc::new(RefCell::new(SyntaxHighlightCache::default()));
        let markdown_cache = Rc::new(RefCell::new(MarkdownBlockCache::default()));
        let styled_text_cache = Rc::new(RefCell::new(StyledTextEntityCache::default()));
        AgentPanel {
            threads,
            storage: None,
            storage_scope: None,
            closed_threads: Vec::new(),
            active: 0,
            theme,
            dest_project: "—".into(),
            dest_branch: None,
            dest_cwd: None,
            recipes: Vec::new(),
            recipes_read_at: None,
            dest_host: LocalHost::shared(),
            dest_host_label: SharedString::default(),
            composer,
            mascot,
            composer_spinner,
            transcript_spinner,
            live_reveal: 0,
            live_key: None,
            live_ticker: false,
            live_rendered_at: None,
            renaming: None,
            transcript_list,
            transcript_scrollbar: ui::ScrollbarState::new(),
            thread_list_hovered: false,
            transcript_font_sizes: settings::get(cx).agent_font_sizes(),
            transcript_top_item_seen: Cell::new(0),
            transcript_focus: cx.focus_handle(),
            tabs_scroll: ScrollHandle::new(),
            drawer_open: false,
            gutter_open: true,
            gutter_todos_open: true,
            gutter_queued_open: true,
            gutter_goal_open: true,
            gutter_threads_open: true,
            gutter_context_open: true,
            pane_width: 0.0,
            embedded: false,
            prompt_context: std::collections::HashMap::new(),
            thread_list_scroll: ScrollHandle::new(),
            thread_list_scrollbar: ui::ScrollbarState::new(),
            transcript_regions: Rc::new(RefCell::new(Vec::new())),
            transcript_region_cursor: Cell::new(RegionId { item: 0, sub: 0 }),
            transcript_selection: None,
            transcript_drag_position: None,
            transcript_autoscroll_running: false,
            syntax_cache,
            markdown_cache,
            styled_text_cache,
            link_cache: Rc::new(RefCell::new(TranscriptLinkCache::default())),
            link_resolutions: Rc::new(RefCell::new(HashMap::new())),
            hovered_link: None,
            pressed_link: None,
            open_menu: None,
            selector_filter: None,
            _selector_keys: None,
            thread_menu: None,
            link_menu: None,
            context_files: Vec::new(),
            context_picker: None,
            context_picker_input: None,
            _context_picker_subscriptions: Vec::new(),
            context_labels: HashMap::new(),
            submit_on_enter,
            token_ticker: false,
            celebrating: false,
            celebrate_gen: 0,
            viewed_thread: None,
            view_pending: None,
            last_rendered_at: None,
            second_ticker: false,
            expanded_thoughts: std::collections::HashSet::new(),
            expanded_steps: std::collections::HashSet::new(),
            expanded_code: std::collections::HashSet::new(),
            expanded_args,
            expanded_inputs: std::collections::HashSet::new(),
            expanded_subagents,
            window_active: true,
            composer_height: COMPOSER_INPUT_DEFAULT,
            resizing_composer: false,
            composer_resize_start_y: 0.0,
            composer_resize_start_height: 0.0,
            catalog: HashMap::new(),
            harness_stock: HashMap::new(),
            login_fingerprints: HashMap::new(),
            prewarm_gen: 0,
            prewarmed: std::collections::HashSet::new(),
            typing_woken: std::collections::HashSet::new(),
            prewarm_order: Vec::new(),
            prewarm_allowed: true,
            prewarm_on_screen: true,
            chat_mode: false,
            chat_rows: Vec::new(),
            chat_search: String::new(),
            chat_artifacts: Vec::new(),
            transcript_search: None,
            preview_exists: RefCell::new(HashMap::new()),
            auto_naming: std::collections::HashSet::new(),
            slash: SlashCompletion::default(),
            mention: MentionCompletion::default(),
            shell_input: false,
            _stop_shell_on_quit: stop_shell_on_quit,
        }
    }

    /// For a new TaskSpace. Does not bring in the usual View's initial demo transcript; starts with one real AgentRun.
    pub fn new_task(theme: Theme, cx: &mut Context<Self>) -> Self {
        // Thread colors **cycle across panels** (2026-07-24 color model: Task colors now inherit from the repository,
        // so rotate globally to avoid every Task's first thread being the same color).
        static TASK_THREAD_COLOR_SEED: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let seed = TASK_THREAD_COLOR_SEED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut panel = Self::new(theme, cx);
        // Many Task cells can be shown in Fleet. Do not prewarm them, so merely displaying them does not add processes.
        panel.prewarm_allowed = false;
        let mut thread = Thread::empty("Task", seed);
        apply_thread_defaults(&mut thread, cx);
        panel.threads = vec![thread];
        panel.active = 0;
        panel
    }

    /// Toggle Enter-to-send. **Only updates the settings store (settings.json is the source of truth)**;
    /// the actual effect (composer update, redraw) happens via `observe_global` (the same path as UI / CLI / MCP).
    pub(crate) fn toggle_submit_on_enter(&mut self, cx: &mut Context<Self>) {
        let value = !self.submit_on_enter;
        let result =
            settings::set_user_value(cx, "submit_on_enter", serde_json::Value::Bool(value));
        self.report_settings_save(result, cx);
    }

    /// Watch the result of saving settings. On failure, ask workspace for a toast (do not silently drop it).
    pub(crate) fn report_settings_save(
        &mut self,
        result: anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = result {
            cx.emit(PanelEvent::SettingsSaveFailed {
                message: settings::save_failure_message(&error),
            });
        }
    }

    /// Set the project name, branch, and cwd shown on the destination chip (called by workspace on project switch).
    /// Receive the persistence DB (called by workspace after startup, M12-1).
    /// If there are past threads, replace the mock seeds and restore them (transcript covers the latest 200 turns).
    pub fn set_storage(&mut self, storage: storage::Storage, cx: &mut Context<Self>) {
        self.set_storage_inner(storage, None, None, cx);
    }

    /// Restore AgentRuns per TaskSpace. `legacy_project` is for one-way migration from DBs where an old version stored a display name;
    /// the next persist updates it to the stable `scope`.
    pub fn set_storage_for_scope(
        &mut self,
        storage: storage::Storage,
        scope: String,
        legacy_project: &str,
        cx: &mut Context<Self>,
    ) {
        self.set_storage_inner(storage, Some(scope), Some(legacy_project), cx);
    }

    /// An independent ACP added at the same work location. Does not restore existing panels' conversations; saves only new ones.
    /// Since the scope is shared, history after restart contains conversations from all panes.
    pub fn set_storage_for_new_pane(&mut self, storage: storage::Storage, scope: String) {
        self.storage = Some(storage);
        self.storage_scope = Some(scope);
        self.persist_thread(self.active);
    }

    pub(crate) fn set_storage_inner(
        &mut self,
        storage: storage::Storage,
        scope: Option<String>,
        legacy_project: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let restored = storage
            .load_threads()
            .unwrap_or_default()
            .into_iter()
            .filter(|row| {
                scope.as_ref().is_none_or(|scope| {
                    row.3 == *scope || legacy_project.is_some_and(|legacy| row.3 == legacy)
                })
            })
            .collect::<Vec<_>>();
        // Clean up remnants of demo threads that older versions seeded into new projects (2026-08-17).
        // Only threads with the exact seed name and zero conversations are targeted; threads ever sent to or renamed are kept.
        let (seed_leftovers, restored): (Vec<_>, Vec<_>) = restored.into_iter().partition(|row| {
            matches!(
                row.1.as_str(),
                "rope design" | "tab color coding" | "gpui startup"
            ) && storage
                .load_recent_turns(&row.0, 1)
                .is_ok_and(|turns| turns.is_empty())
        });
        for row in &seed_leftovers {
            if let Err(error) = storage.delete_thread(&row.0) {
                eprintln!("Failed to clean up demo threads (will retry next startup): {error:#}");
            }
        }
        if !restored.is_empty() {
            let mut threads = Vec::new();
            for (
                id,
                name,
                color_index,
                _project,
                _branch,
                agent,
                // The source of truth for selection is sticky. This is used for **display and initial-launch preference** when sticky is empty.
                last_used_model,
                tokens_used,
                tokens_limit,
                created_at_ms,
                last_input_at_ms,
            ) in restored
            {
                let mut thread = Thread::empty(name, color_index as usize);
                thread.id = id.clone();
                thread.created_at_ms = created_at_ms;
                thread.last_input_at_ms = last_input_at_ms;
                // Old DB rows (agent=NULL) cannot know the agent at save time, so use the current explicit default.
                // New rows restore the thread's own agent and do not silently revert to Claude Code.
                // Added agents (H1) are looked up in the current settings list (matched by id even if renamed).
                let recorded_agent = agent
                    .and_then(|agent| settings::agent_by_label(cx, &agent))
                    .map(|agent| SharedString::from(agent.label().to_string()));
                thread.agent = recorded_agent
                    .clone()
                    .unwrap_or_else(|| default_agent_name(cx));
                // Restored threads also open with **that agent's sticky**. The DB's `threads.model` is
                // a record of "what that thread used", not the source of truth for what to select next
                // (Zed also applies default config on resume). Taking the DB value here would let
                // stale vocabulary in old rows override sticky, falling back to the agent default every time.
                apply_agent_sticky(&mut thread, cx);
                // However, if sticky is **empty** (the pill was never used), use the model that row last used.
                // The session does not start until the first send, so no advertisement has arrived; if we left it
                // empty here, the pill would show "—" until then (a real 0.1.14 issue). Since we do not overwrite sticky,
                // the "stale vocabulary overrides sticky" problem does not occur; a spelling absent from the advertisement
                // is reset to the advertised current by `AgentEvent::Configs`. Old rows without a recorded agent
                // are excluded because they might introduce another vendor's spelling.
                if thread.model.is_empty() && recorded_agent.is_some() {
                    if let Some(model) = last_used_model.filter(|model| !model.is_empty()) {
                        thread.model = model.into();
                    }
                }
                thread.tokens_used = tokens_used.max(0) as u32;
                thread.tokens_shown = thread.tokens_used as f32;
                if tokens_limit > 0 {
                    thread.tokens_max = tokens_limit as u32;
                }
                let turns = storage
                    .load_recent_turns(&id, RESTORED_TURNS)
                    .unwrap_or_default();
                thread.entries = turns.into_iter().map(entry_from_turn).collect();
                thread.persisted_entries = thread.entries.len();
                threads.push(thread);
            }
            // Previous agent-side session id. Key for continuing the conversation on relaunch; none means a new one.
            let sessions = storage.load_thread_sessions().unwrap_or_default();
            // Mark of a human-given name (do not overwrite with the agent's conversation title, O2).
            let custom_names = storage.load_custom_named_threads().unwrap_or_default();
            let muted = muted_thread_ids(&storage);
            let unseen = unseen_thread_marks(&storage);
            for thread in &mut threads {
                if let Some((_, session_id)) = sessions.iter().find(|(id, _)| *id == thread.id) {
                    thread.acp_session_id = Some(session_id.clone());
                }
                thread.name_is_custom = custom_names.contains(&thread.id);
                thread.muted = muted.contains(&thread.id);
                restore_unseen_mark(thread, &unseen);
            }
            self.threads = threads;
            self.active = 0;
        } else {
            // First launch: register only metadata for the current (seed) thread (do not write mock conversation bodies).
            for (index, thread) in self.threads.iter_mut().enumerate() {
                thread.persisted_entries = thread.entries.len();
                let _ = storage.upsert_thread(
                    &thread.id,
                    thread.name.as_ref(),
                    index as i64,
                    scope.as_deref().unwrap_or(""),
                    None,
                    Some(thread.agent.as_ref()),
                    Some(thread.model.as_ref()),
                    thread.tokens_used as i64,
                    thread.tokens_max as i64,
                );
            }
        }
        self.storage = Some(storage);
        self.storage_scope = scope;
        if std::env::var_os("MYCODER_SCROLL_TOP").is_none() {
            self.reset_transcript_list(true); // show the tail (latest) right after restore too
        }
        // Model/mode lists are needed right at startup, so connect first here (fixes 0.1.14's "pill stuck at —").
        self.schedule_prewarm(cx);
        cx.notify();
    }

    /// Append unpersisted entries to the DB and upsert thread metadata (on TurnEnded / send, M12-1).
    pub(crate) fn persist_thread(&mut self, thread_index: usize) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        for index in thread.persisted_entries..thread.entries.len() {
            let (role, content) = match &thread.entries[index] {
                Entry::User(text) => ("user", text.to_string()),
                Entry::AutoPrompt(auto) => (auto_prompt::AUTO_PROMPT_ROLE, auto.wire()),
                Entry::Thinking(text) => ("thinking", text.to_string()),
                Entry::Step { tool, .. } => ("step", tool.to_string()),
                Entry::Agent(text) => ("agent", text.to_string()),
                Entry::Checkpoint { id, label } => ("checkpoint", format!("{id}\t{label}")),
                Entry::Notice(text) => ("notice", text.to_string()),
                Entry::Shell(run) => ("shell", run.stored_content()),
            };
            match storage.insert_turn(&thread.id, role, &content) {
                Ok(turn_id) => {
                    thread.persisted_entries = index + 1;
                    // A `!` row saved while running is rewritten when it finishes.
                    if let Some(Entry::Shell(run)) = thread.entries.get_mut(index) {
                        run.note_stored(turn_id);
                    }
                }
                Err(error) => {
                    eprintln!("Failed to persist the turn: {error:#}");
                    return; // do not advance persisted_entries past here = retry next time
                }
            }
        }
        self.persist_thread_meta(thread_index);
    }

    /// Upsert only thread metadata (name, color, destination, agent, model, cumulative tokens). Does not write bodies
    /// (even if called mid-turn, no truncated generated body is left in the DB).
    pub(crate) fn persist_thread_meta(&self, thread_index: usize) {
        let Some(storage) = self.storage.as_ref() else {
            return;
        };
        let project = self
            .storage_scope
            .clone()
            .unwrap_or_else(|| self.dest_project.to_string());
        let branch = self.dest_branch.clone();
        let Some(thread) = self.threads.get(thread_index) else {
            return;
        };
        // Color index is a reverse lookup in the cyclic palette (0 if not found).
        let color = thread.color;
        let color_index = (0..12).find(|i| thread_color(*i) == color).unwrap_or(0) as i64;
        if let Err(error) = storage.upsert_thread(
            &thread.id,
            thread.name.as_ref(),
            color_index,
            &project,
            branch.as_ref().map(|branch| branch.as_ref()),
            Some(thread.agent.as_ref()),
            Some(thread.model.as_ref()),
            thread.tokens_used as i64,
            thread.tokens_max as i64,
        ) {
            eprintln!("Failed to persist the thread: {error:#}");
        }
    }

    /// Write one row of turn usage (tokens, cost) to the `turn_usage` ledger (O11, source for Stats daily totals).
    /// Do not write turns where the agent reported nothing. Discard when there is no DB (tests, some verification launches).
    pub(crate) fn record_turn_usage(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        let Some(spend) = thread.usage.take_turn() else {
            return;
        };
        let Some(storage) = self.storage.as_ref() else {
            return;
        };
        let record = storage::TurnUsageRecord {
            thread_id: thread.id.clone(),
            agent: thread.agent.to_string(),
            ended_at: now_unix_ms(),
            // Do not write unreported tokens as 0 (leave NULL, R08).
            tokens: spend.tokens.map(|tokens| storage::TurnTokenCounts {
                input: tokens.input,
                output: tokens.output,
                cached_read: tokens.cached_read,
                cached_write: tokens.cached_write,
                total: tokens.total,
            }),
            cost_usd: spend.cost_usd,
            session_cost_usd: spend.session_total_usd,
        };
        // Since this is append-only, do not block the UI thread on DB (R11; do not delay the end-of-turn response).
        let storage = storage.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = storage.record_turn_usage(&record) {
                    eprintln!("Could not record turn usage: {error:#}");
                }
            })
            .detach();
    }

    /// After the first turn, if the name is still the default, ask the AI for a title from the conversation opening (#6, async).
    /// Threads manually renamed or already named (i.e. not placeholders) are excluded. On failure, quietly keep the default name.
    ///
    /// **If the agent sends its own conversation title, leave it to the agent** (O2): an agent that has ever sent `TitleChanged`
    /// is skipped immediately; for an unknown agent, wait [`AGENT_TITLE_GRACE`] and only run our own naming (child process)
    /// if no name arrived in that window.
    pub(crate) fn maybe_auto_name(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        if !settings::get(cx).agent_auto_name {
            return;
        }
        let Some(thread) = self.threads.get(thread_index) else {
            return;
        };
        if !self.needs_own_auto_name(thread, cx) || self.auto_naming.contains(&thread.id) {
            return;
        }
        // Use the opening of the conversation (first user utterance + head of the first agent response) as the excerpt.
        let Some(first_user) = thread.entries.iter().find_map(|entry| match entry {
            Entry::User(text) => Some(text.to_string()),
            _ => None,
        }) else {
            return; // no utterances yet
        };
        let first_agent = thread.entries.iter().find_map(|entry| match entry {
            Entry::Agent(text) => Some(text.chars().take(400).collect::<String>()),
            _ => None,
        });
        let excerpt = match first_agent {
            Some(agent) => format!("User: {first_user}\n\nAgent: {agent}"),
            None => format!("User: {first_user}"),
        };
        let Some(cwd) = self.session_cwd(thread_index) else {
            return;
        };
        let host = self.dest_host.clone();
        // Generate the title with the user's default agent's vendor CLI (stop hardcoding Claude, #6).
        // If the default agent has no one-shot CLI, keep the default title (do not break it).
        let Some(oneshot) = default_oneshot_template(cx) else {
            return;
        };
        let thread_id = thread.id.clone();
        self.auto_naming.insert(thread_id.clone());
        cx.spawn(async move |panel, cx| {
            // Wait briefly for the agent's own naming. If a name appeared, a human renamed it, or we learn this agent
            // sends titles, do not run our own naming (do not spawn a child process).
            cx.background_executor().timer(AGENT_TITLE_GRACE).await;
            let still_needed = panel
                .update(cx, |panel, cx| {
                    let needed = panel
                        .thread_index_by_id(&thread_id)
                        .and_then(|index| panel.threads.get(index))
                        .is_some_and(|thread| panel.needs_own_auto_name(thread, cx));
                    if !needed {
                        panel.auto_naming.remove(&thread_id);
                    }
                    needed
                })
                .unwrap_or(false);
            if !still_needed {
                return;
            }
            let generated = cx
                .background_executor()
                .spawn(
                    async move { project::name_thread_on(host.as_ref(), &cwd, &excerpt, &oneshot) },
                )
                .await;
            panel
                .update(cx, |panel, cx| {
                    panel.auto_naming.remove(&thread_id);
                    let Ok(name) = generated else {
                        return; // claude not installed, etc. → keep the default name (quietly give up)
                    };
                    if let Some(index) = panel.thread_index_by_id(&thread_id) {
                        let thread = &mut panel.threads[index];
                        // If the user manually renamed while generation was pending, respect it.
                        if !thread.name_is_custom && is_placeholder_name(&thread.name) {
                            let name = SharedString::from(name);
                            thread.name = name.clone();
                            cx.emit(PanelEvent::ThreadAutoNamed { name });
                            // Metadata only (if generation drags on, the next turn is already running, so do not write bodies).
                            panel.persist_thread_meta(index);
                            panel.refresh_chat_rows(cx);
                            cx.notify();
                        }
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Whether a thread needs mycoder's own naming (`claude -p` etc.): the human has not named it, it is still the default, and
    /// the agent does not send its own conversation title (O2). "Sends titles" may be known from
    /// another panel's session (shared [`AgentStock`]).
    pub(crate) fn needs_own_auto_name(&self, thread: &Thread, cx: &App) -> bool {
        let agent_names_itself = self.harness_sends_titles(&thread.agent, cx);
        !thread.name_is_custom && is_placeholder_name(&thread.name) && !agent_names_itself
    }

    /// Whether this agent sends its own conversation title (this panel's stock first, then the
    /// shared stock received by another panel's session).
    pub(crate) fn harness_sends_titles(&self, agent: &SharedString, cx: &App) -> bool {
        if let Some(stock) = self.harness_stock.get(agent) {
            return stock.sends_titles;
        }
        cx.try_global::<AgentStock>()
            .and_then(|stock| stock.harness.get(agent))
            .map(|stock| stock.sends_titles)
            .unwrap_or(false)
    }

    /// Color of the thread that touched this path (colored links, M12-4); the most recent thread if several did.
    pub fn touched_color_for(&self, path: &std::path::Path) -> Option<Hsla> {
        self.threads
            .iter()
            .rev()
            .find(|thread| thread.touched_files.iter().any(|touched| touched == path))
            .map(|thread| thread.color)
    }

    /// List of files touched by the active thread (for the "n files touched" chip, M12-4).
    pub fn active_touched_files(&self) -> Vec<std::path::PathBuf> {
        self.threads
            .get(self.active)
            .map(|thread| thread.touched_files.clone())
            .unwrap_or_default()
    }

    /// Replace the destination chip (project name, branch, host, cwd).
    ///
    /// The ＋context candidate file list is **not received here**. Building it requires calling
    /// `list_files` on the host. Update only the destination display immediately,
    /// and deliver the list later via [`Self::set_context_files`] (hang fix, 2026-09-05).
    pub fn set_destination(
        &mut self,
        project: SharedString,
        branch: Option<SharedString>,
        host: Arc<dyn Host>,
        cwd: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let destination_changed = self.dest_host.id() != host.id() || self.dest_cwd != cwd;
        self.dest_project = project;
        self.dest_branch = branch;
        self.dest_host_label = usage::host_label(host.as_ref());
        self.dest_host = host;
        self.dest_cwd = cwd;
        if destination_changed {
            // Do not leave candidates from another project showing (empty until the new list arrives).
            self.context_files.clear();
            // Path link resolution also uses the new root.
            self.forget_link_resolutions();
            for thread in &mut self.threads {
                thread.command_tx = None;
                // Slash commands depend on project settings (commands, skills, MCP). Discard the previous destination's
                // list and refill it from the new session's advertisements (stock is discarded for the same reason).
                thread.commands.clear();
            }
            for stock in self.harness_stock.values_mut() {
                stock.commands.clear();
            }
            // A new destination means a new cwd, i.e. a different session. Clear prewarm attempt history and start fresh.
            self.prewarmed.clear();
            self.prewarm_order.clear();
            // Seed this panel's login fingerprint for the new destination now (a few file stats):
            // without it a never-launched panel derives `login = 0` and would not match the shared
            // stock another panel (or this one later) recorded under the real fingerprint.
            self.refresh_login_fingerprint(cx);
            self.schedule_prewarm(cx);
            // Recipes are also per-destination (O16).
            self.recipes.clear();
            self.refresh_recipes(cx);
        }
        self.sync_running_registry(cx);
        cx.notify();
    }

    /// Replace the ＋context candidate file list (called when background enumeration finishes).
    pub fn set_context_files(&mut self, files: Vec<SharedString>, cx: &mut Context<Self>) {
        if self.context_files == files {
            return;
        }
        self.context_files = files;
        // Re-resolve tokens that could not be resolved before the index arrived (bare filenames work with this index).
        self.forget_link_resolutions();
        // Also refetch candidates for an `@word` typed before the list arrived.
        self.mention.word = None;
        self.refresh_mention_state(cx);
        cx.notify();
    }

    /// Project file candidates used by ＋context / `@` (streamed in by workspace in the background).
    pub fn context_files(&self) -> &[SharedString] {
        &self.context_files
    }

    /// Write this window's state to the running-thread ledger (global, cross-window; for the ⌘O dashboard, M12-12).
    /// Preserve each panel's row, then group by root. Do not overwrite other ACPs' state.
    pub(crate) fn sync_running_registry(&self, cx: &mut Context<Self>) {
        let Some(root) = self.dest_cwd.clone() else {
            return;
        };
        let rows: Vec<(SharedString, Hsla, ThreadActivity)> = self
            .threads
            .iter()
            .map(|thread| (thread.name.clone(), thread.color, thread.activity()))
            .collect();
        let id = cx.entity_id();
        let registry = cx.default_global::<RunningRegistry>();
        registry.1.insert(id, (root, rows));
        registry.rebuild();
    }

    /// Name of the currently active thread (heading "focused worktree" in the lower herd section, M14). None for an empty panel.
    pub fn active_thread_name(&self) -> Option<SharedString> {
        self.threads
            .get(self.active)
            .map(|thread| thread.name.clone())
    }

    /// Index of the currently selected thread (same order as `statuses()`).
    pub fn active_thread(&self) -> usize {
        self.active
    }

    /// Agent (label) spoken to by the currently selected thread. Read by statusbar usage (O11).
    pub fn active_agent(&self) -> Option<SharedString> {
        self.threads
            .get(self.active)
            .map(|thread| thread.agent.clone())
    }

    /// Usage key for the current thread (agent + location + auth environment, R08; statusbar's
    /// chip and popover order). If a session is running, use the key stored on the thread at launch;
    /// otherwise the key it would get with the current destination and settings. Called from rendering, so do not call Host (location was
    /// cached when the destination was received).
    pub fn active_usage_key(&self, cx: &App) -> Option<usage::UsageKey> {
        let thread = self.threads.get(self.active)?;
        Some(match (&thread.command_tx, &thread.usage_key) {
            (Some(_), Some(key)) => key.clone(),
            _ => self.prospective_usage_key(self.active, cx),
        })
    }

    /// Key this thread's session would get if launched with the current destination (location) and settings (`agent_servers.<id>.env`)
    /// (built the same way as [`Self::start_session`]). Does not call Host.
    pub(crate) fn prospective_usage_key(&self, thread_index: usize, cx: &App) -> usage::UsageKey {
        let agent = self
            .threads
            .get(thread_index)
            .map(|thread| thread.agent.clone())
            .unwrap_or_else(|| default_agent_name(cx));
        usage::UsageKey::for_agent(agent, self.dest_host_label.clone(), cx)
    }

    pub fn contains_thread(&self, id: &str) -> bool {
        self.threads.iter().any(|thread| thread.id == id)
    }

    /// Whether to embed in a Fleet work pane. While embedded, do not draw our own thread tab row.
    /// Notify only when the value changes (so calling from render does not cause redraw thrashing).
    pub fn set_embedded(&mut self, embedded: bool, cx: &mut Context<Self>) {
        if self.embedded == embedded {
            return;
        }
        self.embedded = embedded;
        cx.notify();
    }

    pub fn active_color(&self) -> Hsla {
        self.threads
            .get(self.active)
            .map(|thread| thread.color)
            .unwrap_or_else(|| thread_color(0))
    }

    /// For titlebar beacon / statusbar dots: list of (thread name, thread color, state).
    /// UI-SPEC §3: keep running threads' state always visible from the top of the window (the original BACKGROUND pain point).
    pub fn beacons(&self) -> Vec<(SharedString, Hsla, ThreadActivity)> {
        self.threads
            .iter()
            .map(|thread| (thread.name.clone(), thread.color, thread.activity()))
            .collect()
    }

    /// Summary of all threads for the herd sidebar (state list, M14). `beacons()` plus agent type and
    /// token count. Grouping by project (destination) is done on the workspace side across sessions.
    pub fn statuses(&self) -> Vec<AgentStatus> {
        self.threads
            .iter()
            .map(|thread| {
                let activity = thread.activity();
                let just_finished = thread
                    .done_at
                    .is_some_and(|at| at.elapsed() < attention::FINISH_FLASH);
                // While Working, compose live material (not saved). Otherwise use the digest fixed at transition.
                let digest = match activity {
                    ThreadActivity::Working => {
                        thread.live_digest().or_else(|| thread.digest.clone())
                    }
                    _ => thread.digest.clone(),
                };
                let (plan_done, plan_total) = thread.plan_progress();
                AgentStatus {
                    thread_id: SharedString::from(thread.id.clone()),
                    just_finished,
                    name: thread.name.clone(),
                    color: thread.color,
                    activity,
                    agent: thread.agent.clone(),
                    tokens_used: thread.tokens_used,
                    tokens_max: thread.tokens_max,
                    created_at_ms: thread.created_at_ms,
                    last_input_at_ms: thread.last_input_at_ms,
                    last_prompt: thread.last_prompt.clone(),
                    digest,
                    plan_done,
                    plan_total,
                    files_touched: thread.touched_files.len() as u32,
                    turn_elapsed_secs: matches!(
                        activity,
                        ThreadActivity::Working | ThreadActivity::Blocked
                    )
                    .then(|| thread.turn_started_at.map(|at| at.elapsed().as_secs()))
                    .flatten(),
                    muted: thread.muted,
                    tier2: thread.tier2.clone(),
                }
            })
            .collect()
    }

    /// Toggle per-agent mute (P2, 🔕 on the herd row). While muted, this thread's
    /// toasts, completion sound, and OS notifications are suppressed (still in the news feed: visible but silent).
    /// Also stored in the DB (O12; previously it was silently cleared on restart).
    pub fn toggle_thread_mute(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(index) else {
            return;
        };
        thread.muted = !thread.muted;
        if let Some(storage) = &self.storage {
            if let Err(error) = storage.set_thread_muted(&thread.id, thread.muted) {
                eprintln!("Could not save thread mute (will revert on restart): {error:#}");
            }
        }
        cx.notify();
    }
}

impl AgentPanel {
    /// Clear the Done latch with an **explicit acknowledgement** (confirmed Done→Idle transition, P3; herdr's done/idle distinction).
    /// Can be cleared with "Confirm" from Control's queue without opening the thread.
    pub fn mark_done_seen(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        self.mark_thread_viewed(thread_index, cx);
    }

    /// A human viewed the thread: clear the unread mark and notify workspace (mark notifications read).
    /// Items waiting for you remain until answered (`activity()` checks approvals/questions first).
    pub fn mark_thread_viewed(&mut self, thread_index: usize, cx: &mut Context<Self>) {
        let is_active = thread_index == self.active;
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        let cleared = thread.done.take().is_some();
        thread.done_at = None;
        let thread_id = SharedString::from(thread.id.clone());
        if is_active {
            self.viewed_thread = Some(thread_id.to_string());
        }
        if cleared {
            self.persist_unseen_changes();
            self.sync_running_registry(cx);
            cx.notify();
        }
        cx.emit(PanelEvent::ThreadViewed { thread_id, cleared });
    }

    /// Mark a thread "seen" by id (when a notification-history row is marked read). No-op for a closed thread.
    pub fn mark_thread_viewed_by_id(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.thread_index_by_id(thread_id) {
            self.mark_thread_viewed(index, cx);
        }
    }

    /// Clear all unread marks in this panel ("Mark all read" in notification history). Items waiting for you remain until answered.
    pub fn mark_all_done_seen(&mut self, cx: &mut Context<Self>) {
        for index in 0..self.threads.len() {
            if self.threads[index].done.is_some() {
                self.mark_thread_viewed(index, cx);
            }
        }
    }

    /// Write changed unread marks to the DB (persist across restarts). Do not halt operation if unreadable.
    pub(crate) fn persist_unseen_changes(&mut self) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        for thread in &mut self.threads {
            if thread.persisted_unseen == thread.done {
                continue;
            }
            thread.persisted_unseen = thread.done;
            let interrupted = thread.done.map(|reason| reason == TurnEnd::Interrupted);
            if let Err(error) = storage.set_thread_unseen(&thread.id, interrupted) {
                eprintln!("Could not save unread marks (they will be lost on restart): {error:#}");
            }
        }
    }

    /// Called every render: mark a visible thread "seen" after it dwells briefly.
    /// Do not clear on a quick pass (a tab merely passed with ⌃Tab stays unread). If `was_visible` is false,
    /// the thread came back from off screen, so count it as viewed again even if it is the same thread.
    pub(crate) fn note_thread_on_screen(&mut self, was_visible: bool, cx: &mut Context<Self>) {
        if !was_visible || !self.window_active {
            self.viewed_thread = None;
        }
        if !self.window_active {
            return;
        }
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        let already_viewed = self.viewed_thread.as_deref() == Some(thread.id.as_str());
        if (already_viewed && thread.done.is_none())
            || self.view_pending.as_deref() == Some(thread.id.as_str())
        {
            return;
        }
        let thread_id = thread.id.clone();
        self.view_pending = Some(thread_id.clone());
        cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(VIEW_DWELL).await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.view_pending.as_deref() == Some(thread_id.as_str()) {
                    panel.view_pending = None;
                }
                let on_screen = panel.is_visibly_active()
                    && panel
                        .threads
                        .get(panel.active)
                        .is_some_and(|thread| thread.id == thread_id);
                if on_screen {
                    panel.mark_thread_viewed(panel.active, cx);
                }
            });
        })
        .detach();
    }

    /// Whether that thread is currently being viewed (decides whether to add an incoming notification as read).
    pub fn is_thread_on_screen(&self, thread_id: &str) -> bool {
        self.is_visibly_active()
            && self
                .threads
                .get(self.active)
                .is_some_and(|thread| thread.id == thread_id)
    }

    /// Counts for all threads in this panel (basis for unread marks and aggregates).
    pub fn attention_counts(&self) -> AttentionCounts {
        let mut counts = AttentionCounts::default();
        for thread in &self.threads {
            counts.add_activity(thread.activity());
        }
        counts
    }

    /// Activate a specific thread from a herd row / ⌘O (entry point for M14 focus-follows). `index` matches
    /// the order of `statuses()`/`beacons()` (i.e. tab order). Out of range or already active is a no-op.
    pub fn focus_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        self.switch_thread(index, cx);
        // Deliberately opened = seen (unlike a ⌃Tab pass-through, no dwell wait).
        self.mark_thread_viewed(index, cx);
    }

    /// Change the displayed thread. Unlike `focus_thread`, does not mark "seen" (no unread clearing on pass-through).
    pub fn select_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        self.switch_thread(index, cx);
    }
}
