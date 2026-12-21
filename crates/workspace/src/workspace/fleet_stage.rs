//! The Fleet stage. Holds only layout and tab selection; conversations and PTY ownership stay with Session.
use super::fleet_view::pane_space;
use crate::workspace::*;

impl Workspace {
    pub(super) fn stage_cards(&self) -> Vec<(usize, FleetPane)> {
        let active = self.active_slot().map(|slot| slot.task_space.id.clone());
        let mut spaces = Vec::new();
        if self.chrome.stage_columns > 1 {
            spaces.extend(self.chrome.stage_pinned.iter().cloned());
        }
        if let Some(active) = active {
            if !spaces.contains(&active) {
                spaces.push(active);
            }
        }
        let limit = self
            .chrome
            .stage_columns
            .min(((self.chrome.stage_width / 428.) as usize).max(1));
        spaces
            .into_iter()
            .filter_map(|space| {
                let session = self.session_index_for_space(&space)?;
                let slot = &self.project_sessions.projects[session];
                if Some(slot.repository_key()) != self.active_repository_key()
                    || slot.task_space.phase == TaskPhase::Archived
                {
                    return None;
                }
                self.chrome
                    .fleet_cells
                    .iter()
                    .enumerate()
                    .find(|(_, pane)| pane_space(pane) == &space)
                    .map(|(index, _)| (index, FleetPane::Task { space }))
            })
            .take(limit)
            .collect()
    }

    /// While in Fleet, the Agent panel folds its own thread tab row (avoiding duplication with the pane-bar thread tabs).
    /// **Call on every render** (`Workspace::render`). There are multiple entry points for entering/leaving Fleet and adding/removing panels,
    /// so relying on callers would always miss one. Returns immediately if the state is unchanged.
    pub(crate) fn sync_embedded_panels(&mut self, cx: &mut Context<Self>) {
        let state = (
            self.chrome.fleet_mode,
            self.project_sessions
                .sessions()
                .map(|session| session.fleet_agents.len())
                .sum(),
        );
        if self.chrome.embedded_synced == Some(state) {
            return;
        }
        self.chrome.embedded_synced = Some(state);
        let panels: Vec<_> = self
            .project_sessions
            .sessions()
            .flat_map(|session| session.fleet_agents.iter().cloned())
            .collect();
        for panel in panels {
            panel.update(cx, |panel, cx| panel.set_embedded(state.0, cx));
        }
    }

    /// Stage column-count toggle (▯ / ▯▯ / ▯▯▯). No dedicated row; sits at the right of the lineage header (returning vertical space to the stage).
    pub(super) fn render_stage_columns(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut group = div().flex_none().flex().items_center().gap(px(2.));
        for columns in 1..=3usize {
            let on = self.chrome.stage_columns == columns;
            group = group.child(
                div()
                    .id(("stage-layout", columns))
                    .flex_none()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(10.))
                    .text_color(if on { self.theme.fg0 } else { self.theme.fg2 })
                    .when(on, |element| element.bg(self.theme.bg3))
                    .hover(|style| style.bg(self.theme.bg2))
                    .cursor_pointer()
                    .child(SharedString::from("▯".repeat(columns)))
                    .tooltip(Tooltip::text(
                        i18n::t!("fleet.stage_columns", "count" => columns),
                        self.theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.chrome.stage_columns = columns;
                            this.save_state(cx);
                            cx.notify();
                        }),
                    ),
            );
        }
        group.into_any_element()
    }

    pub(super) fn toggle_stage_pin(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        if let Some(index) = self
            .chrome
            .stage_pinned
            .iter()
            .position(|current| current == &space)
        {
            self.chrome.stage_pinned.remove(index);
        } else {
            // Pins for Tasks that no longer exist (deleted or removed elsewhere) do not take a slot.
            let known: Vec<SpaceId> = self
                .chrome
                .stage_pinned
                .iter()
                .filter(|pinned| self.session_index_for_space(pinned).is_some())
                .cloned()
                .collect();
            self.chrome.stage_pinned = known;
            if self.chrome.stage_pinned.len() == 3 {
                self.chrome.stage_pinned.remove(0);
            }
            self.chrome.stage_pinned.push(space);
            self.chrome.stage_columns = self.chrome.stage_pinned.len().max(2);
        }
        // Pins are kept in the window session (survive restarts, O21).
        self.save_state(cx);
        cx.notify();
    }

    /// Whether a card is wide enough to split into "conversation | side pane". If not, the side pane fills the card.
    pub(super) fn stage_card_is_wide(&self) -> bool {
        self.stage_card_width() >= 900.
    }

    /// The open side pane (Changes / Terminal / Files). None if `stage_tabs` points at a conversation.
    pub(super) fn stage_side(&self, space: &SpaceId) -> Option<FleetPane> {
        match self.chrome.stage_tabs.get(space) {
            Some(pane) => (!matches!(pane, FleetPane::Agent { .. } | FleetPane::Task { .. }))
                .then(|| pane.clone()),
            // The bridge (integration card) opens the fleet diagram if nothing is selected yet — entering Fleet shows the fleet.
            None => self
                .session_index_for_space(space)
                .filter(|index| self.is_bridge(*index))
                .map(|_| FleetPane::Formation {
                    space: space.clone(),
                }),
        }
    }

    /// Open/close the bridge's fleet diagram (⚑ Fleet in the lineage header, ⌘⇧G). If not on the bridge, go there first.
    pub(crate) fn toggle_formation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.fleet_repository_key() else {
            return;
        };
        let Some(index) = self.integration_slot_for(&key) else {
            return;
        };
        let space = self.project_sessions.projects[index].task_space.id.clone();
        let on_bridge = self.project_sessions.active == index;
        let open = matches!(self.stage_side(&space), Some(FleetPane::Formation { .. }));
        if on_bridge && open {
            self.set_stage_side(index, None, cx);
            return;
        }
        self.seed_fleet_cells(cx);
        self.switch_project(index, window, cx);
        self.set_stage_side(index, Some(FleetPane::Formation { space }), cx);
    }

    /// Whether this is the bridge (integration card where Captain lives). Even if a repository has multiple integration slots, only the one
    /// on the main worktree qualifies (same `integration_slot_for` as the sidebar, + Task and Captain; O21).
    pub(super) fn is_bridge(&self, session_index: usize) -> bool {
        self.project_sessions
            .projects
            .get(session_index)
            .is_some_and(|slot| {
                self.integration_slot_for(slot.repository_key()) == Some(session_index)
            })
    }

    /// The panel shown in a card's conversation pane. Even with a side pane open, the operation target (`agent_panel`) does not move.
    pub(super) fn conversation_panel(&self, session_index: usize) -> Entity<AgentPanel> {
        let session = self
            .project_sessions
            .session(session_index)
            .expect("session index");
        if let Some(FleetPane::Agent { panel, .. }) = self
            .chrome
            .stage_tabs
            .get(&self.project_sessions.projects[session_index].task_space.id)
        {
            return panel.clone();
        }
        if session.fleet_agents.contains(&session.agent_panel) {
            session.agent_panel.clone()
        } else {
            session.fleet_agents[0].clone()
        }
    }

    pub(super) fn set_stage_side(
        &mut self,
        session_index: usize,
        side: Option<FleetPane>,
        cx: &mut Context<Self>,
    ) {
        // "Changes" = change review (O6; the Task's base is the default comparison). Pass the base and loader when opening (no git during render).
        if matches!(side, Some(FleetPane::Diff { .. })) {
            self.activate_review(session_index, cx);
        }
        let space = self.project_sessions.projects[session_index]
            .task_space
            .id
            .clone();
        let pane = side.unwrap_or_else(|| FleetPane::Agent {
            space: space.clone(),
            panel: self.conversation_panel(session_index),
        });
        self.chrome.stage_tabs.insert(space, pane);
        cx.notify();
    }

    /// Two `+N −M` chips (added = ok / removed = err; git vocabulary, so colors follow the diff sign, not status). Empty when no diff or not fetched.
    pub(super) fn shortstat_chips(
        &self,
        shortstat: Option<(usize, usize)>,
    ) -> Vec<gpui::AnyElement> {
        let Some((added, deleted)) = shortstat.filter(|stat| *stat != (0, 0)) else {
            return Vec::new();
        };
        vec![
            div()
                .flex_none()
                .text_size(px(10.))
                .text_color(self.theme.ok)
                .child(SharedString::from(format!("+{added}")))
                .into_any_element(),
            div()
                .flex_none()
                .text_size(px(10.))
                .text_color(self.theme.err)
                .child(SharedString::from(format!("−{deleted}")))
                .into_any_element(),
        ]
    }

    /// A thread tab's ×. If closing leaves the panel empty, move the conversation pane to a remaining conversation
    /// (panels added with ＋ are removed from the list too; the first panel stays as the Task's initial panel).
    pub(super) fn close_task_thread(
        &mut self,
        session_index: usize,
        panel: &Entity<AgentPanel>,
        thread: usize,
        cx: &mut Context<Self>,
    ) {
        panel.update(cx, |panel, cx| panel.close_thread(thread, cx));
        if panel.read(cx).statuses().is_empty() {
            let space = self.project_sessions.projects[session_index]
                .task_space
                .id
                .clone();
            let session = self
                .project_sessions
                .session_mut(session_index)
                .expect("session index");
            if session.fleet_agents.first() != Some(panel) {
                session.fleet_agents.retain(|candidate| candidate != panel);
                self.chrome.fleet_cells.retain(|pane| !matches!(pane, FleetPane::Agent { panel: candidate, .. } if candidate == panel));
            }
            let session = self
                .project_sessions
                .session_mut(session_index)
                .expect("session index");
            if let Some(next) = session
                .fleet_agents
                .iter()
                .find(|candidate| !candidate.read(cx).statuses().is_empty())
                .cloned()
            {
                session.agent_panel = next.clone();
                if matches!(
                    self.chrome.stage_tabs.get(&space),
                    Some(FleetPane::Agent { .. })
                ) {
                    self.chrome
                        .stage_tabs
                        .insert(space.clone(), FleetPane::Agent { space, panel: next });
                }
            }
        }
        cx.notify();
    }

    fn task_shells(&self, space: &SpaceId) -> Vec<FleetPane> {
        self.chrome
            .fleet_cells
            .iter()
            .filter(|pane| matches!(pane, FleetPane::Shell { space: owner, .. } if owner == space))
            .cloned()
            .collect()
    }

    /// One thread tab (colored ● + name; selected has a 2px top line).
    /// Status faces, lines, motion and bold follow the Editor tabs (UI-SPEC §8 "Awaiting approval").
    pub(super) fn thread_tab(
        &self,
        id: impl Into<gpui::ElementId>,
        state_id: String,
        status: &agent_panel::AgentStatus,
        selected: bool,
        animate: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let (color, activity) = (status.color, status.activity);
        let attention = agent_panel::wants_attention(activity);
        div()
            .id(id)
            .relative()
            .overflow_hidden()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .h_full()
            .border_t_2()
            .border_color(if selected {
                color
            } else {
                gpui::transparent_black()
            })
            .when(selected, |element| element.bg(self.theme.bg1))
            .text_size(px(11.))
            .text_color(if selected || attention {
                self.theme.fg0
            } else if activity == agent_panel::ThreadActivity::Idle {
                self.theme.fg2
            } else {
                self.theme.fg1
            })
            .when(attention, |element| element.font_weight(FontWeight::BOLD))
            .cursor_pointer()
            .children(agent_panel::thread_state_layers(
                state_id,
                &self.theme,
                color,
                activity,
                status.just_finished,
                agent_panel::StateEdge::Top,
                animate,
            ))
            .child(div().flex_none().size(px(7.)).rounded_full().bg(color))
            .child(status.name.clone())
    }

    /// Side-pane toggle (a segment, not a tab. Click to open beside the conversation, click again to close).
    pub(super) fn side_toggle(
        &self,
        id: impl Into<gpui::ElementId>,
        label: SharedString,
        count: Option<usize>,
        open: bool,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(20.))
            .px(px(9.))
            .rounded(px(5.))
            .text_size(px(11.))
            .text_color(if open { self.theme.fg0 } else { self.theme.fg1 })
            .when(open, |element| {
                element
                    .bg(self.theme.bg2)
                    .border_1()
                    .border_color(self.theme.border)
            })
            .hover(|style| style.bg(self.theme.bg2))
            .cursor_pointer()
            .tooltip(Tooltip::text(
                i18n::t!("fleet.side_tip"),
                self.theme.clone(),
            ))
            .child(label)
            .when_some(count.filter(|count| *count > 0), |element, count| {
                element.child(
                    div()
                        .text_size(px(10.))
                        .text_color(self.theme.fg2)
                        .child(SharedString::from(count.to_string())),
                )
            })
    }

    /// Side-pane header (name + extra + × at the right). `extras` go right after the name (e.g. terminal serial chips).
    /// Height matches the conversation column's thread tab row: 30px (so the two columns line up when split).
    pub(super) fn side_header(
        &self,
        id: impl Into<gpui::ElementId>,
        title: SharedString,
        extras: Vec<gpui::AnyElement>,
        detail: Option<SharedString>,
        close: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .pl(px(12.))
            .pr(px(6.))
            .border_b_1()
            .border_color(self.theme.border)
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(self.theme.fg0)
                    .child(title),
            )
            .children(extras)
            .when_some(detail, |element, detail| {
                element.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.))
                        .text_color(self.theme.fg2)
                        .child(detail),
                )
            })
            .child(
                div()
                    .id(id)
                    .flex_none()
                    .ml_auto()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .text_color(self.theme.fg2)
                    .hover(|style| style.bg(self.theme.bg2))
                    .cursor_pointer()
                    .child("×")
                    .tooltip(Tooltip::text(
                        i18n::t!("fleet.side_close"),
                        self.theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| close(this, window, cx)),
                    ),
            )
    }

    /// Thread tab row: tabs for threads (conversations with AI) only, at the top of the conversation column, plus ＋ (add conversation) (FLEET §3.5).
    /// "Who to talk to" and "what to place alongside" are separate axes, so Changes / Terminal / Files are not listed here (they are on the Task header's
    /// `render_side_toggles`). On a narrow card with the side pane filling the card, the whole conversation column is hidden.
    pub(super) fn render_thread_tabs(
        &self,
        session_index: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let session = self
            .project_sessions
            .session(session_index)
            .expect("session index");
        let space = self.project_sessions.projects[session_index]
            .task_space
            .id
            .clone();
        let wide = self.stage_card_is_wide();
        let side = self.stage_side(&space);
        let conversation = self.conversation_panel(session_index);
        let mut bar = div()
            .id(("task-tabs", session_index))
            .flex_none()
            .flex()
            .overflow_x_scroll()
            .items_center()
            .h(px(30.))
            .px(px(6.))
            .border_b_1()
            .border_color(self.theme.border);
        let mut tab_index = 0usize;
        let thread_total: usize = session
            .fleet_agents
            .iter()
            .map(|panel| panel.read(cx).statuses().len())
            .sum();
        // Bridge (integration): Captain is "the thread living in main", so seat it at the head of the thread tabs with ⚑.
        // If no Captain is appointed, that same spot becomes the appointment entry (click shows the appointment panel in the conversation pane).
        let bridge = self.is_bridge(session_index);
        let captain_agent = settings::get(cx).captain_agent.clone();
        let appointing = bridge && self.chrome.captain_appointing && captain_agent.is_none();
        if bridge {
            let main_panel = session.fleet_agents[0].clone();
            let captain_thread = main_panel
                .read(cx)
                .statuses()
                .iter()
                .position(|status| captain::is_captain_thread_name(&status.name));
            let selected = (wide || side.is_none())
                && match (&captain_agent, captain_thread) {
                    (Some(_), Some(thread)) => {
                        main_panel == conversation && main_panel.read(cx).active_thread() == thread
                    }
                    _ => appointing,
                };
            let label: SharedString = if captain_agent.is_some() {
                i18n::t!("captain.title").into()
            } else {
                i18n::t!("captain.appoint_tab").into()
            };
            bar = bar.child(
                div()
                    .id(("task-tab-captain", session_index))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .h_full()
                    .border_t_2()
                    .border_color(if selected {
                        self.accent()
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |element| element.bg(self.theme.bg1))
                    .text_size(px(11.))
                    .text_color(if selected {
                        self.theme.fg0
                    } else {
                        self.theme.fg1
                    })
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_none()
                            .text_color(if captain_agent.is_some() {
                                self.accent()
                            } else {
                                self.theme.fg2
                            })
                            .child("⚑"),
                    )
                    .child(label)
                    .tooltip(Tooltip::text(
                        i18n::t!("captain.tab_tip", "key" => keymap_core::keystroke_label("ctrl-0")),
                        self.theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.focus_captain(&FocusCaptain, window, cx)
                        }),
                    ),
            );
        }
        for panel in &session.fleet_agents {
            for (thread, status) in panel.read(cx).statuses().into_iter().enumerate() {
                // The Captain thread during appointment is represented by the ⚑ tab above (do not list it twice).
                if bridge
                    && captain_agent.is_some()
                    && captain::is_captain_thread_name(&status.name)
                {
                    continue;
                }
                // While the side pane fills a narrow card, show no thread as "selected" (clicking returns to the conversation).
                let selected = !appointing
                    && panel == &conversation
                    && panel.read(cx).active_thread() == thread
                    && (wide || side.is_none());
                let panel = panel.clone();
                // × only on the selected tab, never on the last one (a Task always keeps one conversation). Closing uses the existing single `close_thread`.
                let close = (selected && thread_total > 1).then(|| {
                    let panel = panel.clone();
                    div().id(("task-tab-close", session_index * 10000 + tab_index)).flex_none().size(px(16.)).flex().items_center().justify_center().rounded(px(4.))
                        .text_size(px(11.)).text_color(self.theme.fg2).hover(|style| style.bg(self.theme.bg2)).cursor_pointer().child("×")
                        .tooltip(Tooltip::text(i18n::t!("fleet.tab_close_thread", "key" => keymap_core::keystroke_label("ctrl-shift-t")), self.theme.clone()))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_task_thread(session_index, &panel, thread, cx);
                        }))
                });
                bar = bar.child(
                    self.thread_tab(
                        ("task-tab", session_index * 10000 + tab_index),
                        format!("task-tab-state-{}", status.thread_id),
                        &status,
                        selected,
                        self.window_active && !cx.reduce_motion(),
                    )
                    .children(close)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.switch_project(session_index, window, cx);
                            this.chrome.captain_appointing = false;
                            panel.update(cx, |panel, cx| panel.focus_thread(thread, cx));
                            this.project_sessions.projects[session_index]
                                .session
                                .agent_panel = panel.clone();
                            let space = this.project_sessions.projects[session_index]
                                .task_space
                                .id
                                .clone();
                            if !this.stage_card_is_wide() || this.stage_side(&space).is_none() {
                                this.chrome.stage_tabs.insert(
                                    space.clone(),
                                    FleetPane::Agent {
                                        space,
                                        panel: panel.clone(),
                                    },
                                );
                            }
                            cx.notify();
                        }),
                    ),
                );
                tab_index += 1;
            }
        }
        bar = bar.child(
            div()
                .id(("task-tab-add", session_index))
                .flex_none()
                .px(px(8.))
                .h_full()
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(self.theme.fg2)
                .hover(|style| style.text_color(self.theme.fg0))
                .cursor_pointer()
                .child("＋")
                .tooltip(Tooltip::text(
                    i18n::t!("fleet.tab_add_thread"),
                    self.theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.switch_project(session_index, window, cx);
                        this.add_fleet_agent(cx);
                    }),
                ),
        );
        bar.into_any_element()
    }

    /// Side-pane toggles (right of the Task header, FLEET §3.5). Changes / Terminal / Files belong to the Task (worktree),
    /// not conversation partners, so they live on a separate row from the thread tabs. The bridge starts with the fleet diagram and Captain log.
    pub(super) fn render_side_toggles(
        &self,
        session_index: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let session = self
            .project_sessions
            .session(session_index)
            .expect("session index");
        let space = self.project_sessions.projects[session_index]
            .task_space
            .id
            .clone();
        let side = self.stage_side(&space);
        let bridge = self.is_bridge(session_index);
        let shells = self.task_shells(&space).len();
        // The leading vertical line separates it from the Task status and "Next" on the left (clicking reads as a block that opens a pane).
        let mut toggles = div().flex_none().flex().items_center().gap(px(2.)).child(
            div()
                .flex_none()
                .w(px(1.))
                .h(px(12.))
                .mr(px(4.))
                .bg(self.theme.border),
        );
        if bridge {
            toggles = toggles.child(
                self.side_toggle(
                    ("task-side-formation", session_index),
                    i18n::t!("fleet.formation").into(),
                    None,
                    matches!(side, Some(FleetPane::Formation { .. })),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.switch_project(session_index, window, cx);
                        let space = this.project_sessions.projects[session_index]
                            .task_space
                            .id
                            .clone();
                        let open =
                            matches!(this.stage_side(&space), Some(FleetPane::Formation { .. }));
                        this.set_stage_side(
                            session_index,
                            (!open).then_some(FleetPane::Formation { space }),
                            cx,
                        );
                    }),
                ),
            );
            toggles = toggles.child(
                self.side_toggle(
                    ("task-side-captain-log", session_index),
                    i18n::t!("captain.log").into(),
                    Some(self.captain_log_count()),
                    matches!(side, Some(FleetPane::CaptainLog { .. })),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.switch_project(session_index, window, cx);
                        let space = this.project_sessions.projects[session_index]
                            .task_space
                            .id
                            .clone();
                        let open =
                            matches!(this.stage_side(&space), Some(FleetPane::CaptainLog { .. }));
                        this.set_stage_side(
                            session_index,
                            (!open).then_some(FleetPane::CaptainLog { space }),
                            cx,
                        );
                    }),
                ),
            );
        }
        toggles = toggles.child(
            self.side_toggle(
                ("task-side-diff", session_index),
                i18n::t!("fleet.tab_diff").into(),
                None,
                matches!(side, Some(FleetPane::Diff { .. })),
            )
            .children(self.shortstat_chips(session.repository.shortstat()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.switch_project(session_index, window, cx);
                    let space = this.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone();
                    if matches!(this.stage_side(&space), Some(FleetPane::Diff { .. })) {
                        this.set_stage_side(session_index, None, cx);
                        return;
                    }
                    this.refresh_git_status_for(session_index, cx);
                    this.set_stage_side(session_index, Some(FleetPane::Diff { space }), cx);
                }),
            ),
        );
        toggles = toggles.child(
            self.side_toggle(
                ("task-side-terminal", session_index),
                i18n::t!("fleet.tab_terminal").into(),
                Some(shells),
                matches!(side, Some(FleetPane::Shell { .. })),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.switch_project(session_index, window, cx);
                    let space = this.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone();
                    if matches!(this.stage_side(&space), Some(FleetPane::Shell { .. })) {
                        this.set_stage_side(session_index, None, cx);
                        return;
                    }
                    // If there are none, create one here (don't make the user look for "Add terminal" first).
                    match this.task_shells(&space).into_iter().next() {
                        Some(shell) => this.set_stage_side(session_index, Some(shell), cx),
                        None => this.add_terminal_to_selected_task(cx),
                    }
                }),
            ),
        );
        toggles = toggles.child(
            self.side_toggle(
                ("task-side-files", session_index),
                i18n::t!("fleet.tab_files").into(),
                None,
                matches!(side, Some(FleetPane::Editor { .. })),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.switch_project(session_index, window, cx);
                    let space = this.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone();
                    let open = matches!(this.stage_side(&space), Some(FleetPane::Editor { .. }));
                    this.set_stage_side(
                        session_index,
                        (!open).then_some(FleetPane::Editor { space }),
                        cx,
                    );
                }),
            ),
        );
        toggles
    }

    /// Side-pane body (header + content). Add a terminal via the ＋ on the header's serial chip.
    pub(super) fn render_side_pane(
        &self,
        session_index: usize,
        side: FleetPane,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let session = self
            .project_sessions
            .session(session_index)
            .expect("session index");
        let slot = &self.project_sessions.projects[session_index];
        let space = slot.task_space.id.clone();
        let mut extras: Vec<gpui::AnyElement> = Vec::new();
        let (title, detail, body): (SharedString, Option<SharedString>, gpui::AnyElement) =
            match &side {
                FleetPane::Shell { id, .. } => {
                    for (number, shell) in self.task_shells(&space).into_iter().enumerate() {
                        let current = shell == side;
                        extras.push(
                            div()
                                .id(("task-shell", session_index * 100 + number))
                                .flex_none()
                                .min_w(px(18.))
                                .h(px(18.))
                                .px(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .text_size(px(10.))
                                .text_color(if current {
                                    self.theme.fg0
                                } else {
                                    self.theme.fg2
                                })
                                .when(current, |element| element.bg(self.theme.bg2))
                                .cursor_pointer()
                                .child(SharedString::from((number + 1).to_string()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_stage_side(session_index, Some(shell.clone()), cx)
                                    }),
                                )
                                .into_any_element(),
                        );
                    }
                    extras.push(
                        div()
                            .id(("task-shell-add", session_index))
                            .flex_none()
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(self.theme.fg2)
                            .hover(|style| style.bg(self.theme.bg2))
                            .cursor_pointer()
                            .child("＋")
                            .tooltip(Tooltip::text(
                                i18n::t!("fleet.tab_add_terminal"),
                                self.theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.switch_project(session_index, window, cx);
                                    this.add_terminal_to_selected_task(cx);
                                }),
                            )
                            .into_any_element(),
                    );
                    let body = session
                        .terminal_dock
                        .read(cx)
                        .session(*id)
                        .map(|terminal| {
                            terminal
                                .cached(StyleRefinement::default().size_full())
                                .into_any_element()
                        })
                        .unwrap_or_else(|| div().into_any_element());
                    (
                        i18n::t!("fleet.tab_terminal").into(),
                        Some(format!("⎇ {}", slot.branch.as_deref().unwrap_or("")).into()),
                        body,
                    )
                }
                FleetPane::Terminal { .. } => (
                    i18n::t!("fleet.tab_terminal").into(),
                    None,
                    session
                        .terminal_dock
                        .clone()
                        .cached(StyleRefinement::default().flex().flex_col().size_full())
                        .into_any_element(),
                ),
                FleetPane::Tests { .. } => (
                    i18n::t!("fleet.tab_terminal").into(),
                    None,
                    session
                        .tests_dock
                        .clone()
                        .cached(StyleRefinement::default().flex().flex_col().size_full())
                        .into_any_element(),
                ),
                FleetPane::Editor { .. } => (
                    i18n::t!("fleet.tab_files").into(),
                    Some(i18n::t!("fleet.files_hint").into()),
                    self.render_stage_files(session_index, cx),
                ),
                FleetPane::Formation { .. } => {
                    extras = self.render_graph_view_chips(cx);
                    let tasks = self
                        .project_sessions
                        .projects
                        .iter()
                        .filter(|candidate| {
                            candidate.repository_key() == slot.repository_key()
                                && !candidate.task_space.is_integration()
                                && candidate.task_space.phase != TaskPhase::Archived
                        })
                        .count();
                    (
                        i18n::t!("fleet.formation").into(),
                        Some(i18n::t!("fleet.tasks_count", "n" => tasks).into()),
                        div()
                            .id(("stage-formation", session_index))
                            .size_full()
                            .overflow_y_scroll()
                            .child(self.render_formation(cx))
                            .into_any_element(),
                    )
                }
                FleetPane::CaptainLog { .. } => (
                    i18n::t!("captain.log").into(),
                    Some(i18n::t!("captain.human_gate").into()),
                    self.render_captain_log(),
                ),
                // Content is the change review (O6; file tree on the left, line comments O7). Read the diff without leaving Fleet and send notes
                // to the neighboring conversation. Counts and `+N −M` come from the review header (including untracked files), so the pane header
                // shows only the name and × (no duplicates or conflicting counts). Sessions without a review fall back to a file list.
                _ => match session.review.clone() {
                    Some(review) => (
                        i18n::t!("fleet.tab_diff").into(),
                        None,
                        review
                            .cached(StyleRefinement::default().size_full())
                            .into_any_element(),
                    ),
                    None => {
                        extras.extend(self.shortstat_chips(session.repository.shortstat()));
                        let files = session.repository.task_files.len();
                        (
                            i18n::t!("fleet.tab_diff").into(),
                            Some(i18n::t!("fleet.diff_files", "count" => files).into()),
                            self.render_stage_changes(session_index, cx),
                        )
                    }
                },
            };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.side_header(
                ("task-side-close", session_index),
                title,
                extras,
                detail,
                move |this, _, cx| this.set_stage_side(session_index, None, cx),
                cx,
            ))
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
            .into_any_element()
    }

    /// Approximate width of one card. Used to decide whether to split and to convert side-pane drag distances.
    pub(super) fn stage_card_width(&self) -> f32 {
        let cards = self.stage_cards().len().max(1) as f32;
        (self.chrome.stage_width - 20. - 8. * (cards - 1.)) / cards
    }

    /// Card body = conversation | divider (drag to resize) | side pane. If too narrow, the side pane fills the card.
    pub(super) fn render_card_body(
        &self,
        id: impl Into<gpui::ElementId>,
        conversation: gpui::AnyElement,
        side: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match side {
            None => conversation,
            Some(side) if self.stage_card_is_wide() => div()
                .size_full()
                .flex()
                .child(div().flex_1().min_w_0().h_full().child(conversation))
                .child(
                    div()
                        .id(id)
                        .flex_none()
                        .w(px(RESIZE_HANDLE_WIDTH))
                        .h_full()
                        .border_l_1()
                        .border_color(self.theme.border)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(|style| style.bg(self.theme.border))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.chrome.resizing_side =
                                    Some((this.chrome.side_pane_ratio, this.stage_card_width()));
                                this.chrome.resize_start_x = f32::from(event.position.x);
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .w(gpui::relative(self.chrome.side_pane_ratio))
                        .h_full()
                        .child(side),
                )
                .into_any_element(),
            Some(side) => side,
        }
    }

    pub(super) fn render_lineage_strip(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut strip = div()
            .id("lineage-strip")
            .h_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .overflow_x_scroll();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if Some(slot.repository_key()) != self.active_repository_key()
                || slot.task_space.phase == TaskPhase::Archived
            {
                continue;
            }
            strip = strip.child(
                div()
                    .id(("lineage-task", index))
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(slot.color)
                    .cursor_pointer()
                    .child(SharedString::from(format!(
                        "{} {}",
                        if slot.task_space.is_integration() {
                            "━"
                        } else if slot.task_space.phase == TaskPhase::Integrated {
                            "╰━"
                        } else {
                            "┬━"
                        },
                        slot.task_space.title
                    )))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.switch_project(index, window, cx);
                        }),
                    ),
            );
        }
        strip.into_any_element()
    }
}

impl Workspace {
    /// Fallback Changes pane: files this Task changed relative to its base (status char + path + `+N −M`).
    /// Click opens that file's diff in the Editor (compared with the Task's base, O1). The normal Changes pane is the change review
    /// (O6); this is shown only for sessions without a review.
    /// Per-card lists are built here (the full Git workspace is a center tab, not a
    /// card surface) — the cause of empty "Changes" panes since F2 (2026-09-20).
    pub(super) fn render_stage_changes(
        &self,
        session: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let root = self.project_sessions.projects[session]
            .worktree
            .root()
            .to_path_buf();
        let base = self.project_sessions.projects[session]
            .task_space
            .diff_base();
        let files = &self
            .project_sessions
            .session(session)
            .expect("session index")
            .repository
            .task_files;
        if files.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(self.theme.fg2)
                .child(SharedString::from(i18n::t!("fleet.diff_empty")))
                .into_any_element();
        }
        let mut list = div()
            .id(("stage-changes", session))
            .size_full()
            .overflow_y_scroll()
            .py(px(4.));
        for (index, file) in files.iter().enumerate() {
            let path = file.path.clone();
            let base = base.clone();
            let relative = path.strip_prefix(&root).unwrap_or(&path);
            let name = relative
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let folder = relative
                .parent()
                .map(|parent| parent.to_string_lossy().to_string())
                .filter(|parent| !parent.is_empty());
            let tint = Self::git_tint(&self.theme, file.kind);
            list = list.child(
                div()
                    .id(("stage-change", session * 100000 + index))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(12.))
                    .h(px(24.))
                    .text_size(px(12.))
                    .hover(|style| style.bg(self.theme.bg2))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_none()
                            .w(px(10.))
                            .text_size(px(10.5))
                            .text_color(tint)
                            .child(Self::git_letter(file.kind)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(self.theme.fg0)
                            .child(SharedString::from(name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.5))
                            .text_color(self.theme.fg2)
                            .when_some(folder, |element, folder| {
                                element.child(SharedString::from(folder))
                            }),
                    )
                    .children(self.shortstat_chips(Some((file.added, file.deleted))))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.switch_project(session, window, cx);
                            this.chrome.fleet_mode = false;
                            this.open_diff_tab_for(path.clone(), None, base.clone(), window, cx);
                        }),
                    ),
            );
        }
        list.into_any_element()
    }

    /// Files pane: worktree tree. Row = ▸/▾ + name + a git status char at the right (same vocabulary as the explorer).
    /// Clicking a file opens it in the Editor (Fleet has no editor of its own).
    pub(super) fn render_stage_files(
        &self,
        session: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let slot = &self.project_sessions.projects[session];
        let status = &self
            .project_sessions
            .session(session)
            .expect("session index")
            .repository
            .status;
        let mut tree = div()
            .id(("stage-files", session))
            .size_full()
            .overflow_y_scroll()
            .py(px(4.));
        for (index, row) in slot.explorer.rows.iter().enumerate() {
            let path = row.path.clone();
            let directory = row.is_dir;
            let label = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let change = status.get(&path).copied();
            let glyph = if !directory {
                ""
            } else if row.is_expanded {
                "▾"
            } else {
                "▸"
            };
            tree = tree.child(
                div()
                    .id(("stage-file", session * 100000 + index))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .pl(px(10. + row.depth as f32 * 12.))
                    .pr(px(10.))
                    .h(px(22.))
                    .text_size(px(12.))
                    .text_color(change.map_or(
                        if directory {
                            self.theme.fg1
                        } else {
                            self.theme.fg0
                        },
                        |change| Self::git_tint(&self.theme, change),
                    ))
                    .hover(|style| style.bg(self.theme.bg2))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_none()
                            .w(px(10.))
                            .text_size(px(9.))
                            .text_color(self.theme.fg2)
                            .child(glyph),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(label)),
                    )
                    .when_some(change, |element, change| {
                        element.child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .child(Self::git_letter(change)),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.switch_project(session, window, cx);
                            if directory {
                                this.toggle_dir(path.clone(), cx);
                            } else {
                                this.chrome.fleet_mode = false;
                                this.open_file(path.clone(), window, cx);
                            }
                        }),
                    ),
            );
        }
        tree.into_any_element()
    }
}

impl Workspace {
    pub(super) fn render_task_header(
        &self,
        cell: usize,
        space: &SpaceId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(index) = self.session_index_for_space(space) else {
            return div().into_any_element();
        };
        let slot = &self.project_sessions.projects[index];
        let phase = slot.task_space.phase;
        // "Next" for a Task stopped on a question is not approval; open the question's thread and answer it (O12).
        let question_only =
            phase == TaskPhase::Blocked && self.question_only_thread(index, cx).is_some();
        // "Next" for a Task with conflicts found during the integration dry run asks the agent to fix them (O19).
        let conflicted = phase == TaskPhase::MergeReady && self.task_conflicts(space).is_some();
        // The bridge (integration) has no Task phase — show its role (integration · protected).
        let (phase_key, action_key) = if slot.task_space.is_integration() {
            ("fleet.integration_row", "fleet.next_review")
        } else {
            match phase {
                TaskPhase::MergeReady if conflicted => ("fleet.phase_review", "fleet.next_resolve"),
                TaskPhase::Blocked if question_only => ("fleet.phase_blocked", "fleet.next_answer"),
                TaskPhase::Blocked => ("fleet.phase_blocked", "fleet.next_allow"),
                TaskPhase::Failed | TaskPhase::ChangesRequested => {
                    ("fleet.phase_failed", "fleet.next_fix")
                }
                TaskPhase::ReviewReady => ("fleet.phase_review", "fleet.next_review"),
                TaskPhase::MergeReady => ("fleet.phase_review", "control.integrate"),
                TaskPhase::Integrating | TaskPhase::Integrated => {
                    ("fleet.phase_integrated", "fleet.cleanup_tip")
                }
                _ => ("fleet.phase_working", "fleet.next_review"),
            }
        };
        let renaming = self
            .chrome
            .task_renaming
            .as_ref()
            .filter(|rename| rename.index == index && rename.site == RenameSite::Cell)
            .map(|rename| rename.editor.clone());
        let title = if let Some(editor) = renaming {
            div().h(px(22.)).child(editor).into_any_element()
        } else {
            div()
                .id(("task-title", index))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(self.theme.fg0)
                .child(slot.task_space.title.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            this.start_task_rename(index, RenameSite::Cell, window, cx);
                        }
                    }),
                )
                .into_any_element()
        };
        // The right side (Next, side-pane toggles, ⤢ ⋯) is one block. On narrow cards (2–3 columns) where it doesn't fit, wrap the whole block to the right of the second row
        // The title shrinks while keeping a readable width, and the branch name shrinks with an ellipsis.
        let actions = div().flex_none().ml_auto().flex().items_center().gap(px(7.))
            .when(index == self.project_sessions.active && !slot.task_space.is_integration(), |actions| actions.child(
                div().id(("task-next", index)).cursor_pointer().text_size(px(10.)).text_color(self.theme.fg1).child(SharedString::from(i18n::t!(action_key)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let space = this.project_sessions.projects[index].task_space.id.clone();
                        match phase {
                            TaskPhase::MergeReady if conflicted => this.ask_task_to_resolve_conflicts(space, cx),
                            TaskPhase::MergeReady => this.integrate_task(space, cx),
                            TaskPhase::Integrated | TaskPhase::Integrating => this.open_fleet_cell_menu(cell, event.position, cx),
                            TaskPhase::Failed | TaskPhase::ChangesRequested => {
                                let panel = this.project_sessions.projects[index].session.agent_panel.clone();
                                panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
                            }
                            TaskPhase::Blocked => {
                                let pending = this.project_sessions.projects[index].session.agent_statuses(cx).into_iter().find_map(|(panel, thread, _)| {
                                    let card = panel.read(cx).permission_card(thread)?;
                                    let option = card.options.iter().find(|(_, kind, _)| *kind == agent_panel::AgentPermissionKind::Allow)?.0;
                                    Some((panel, thread, option))
                                });
                                if let Some((panel, thread, option)) = pending {
                                    panel.update(cx, |panel, cx| panel.respond_permission(thread, option, cx));
                                    this.transition_task_space(index, TaskPhase::Working, "permission_resolved", None, cx);
                                } else if let Some((panel, thread)) = this.question_only_thread(index, cx) {
                                    this.project_sessions.projects[index].session.agent_panel = panel.clone();
                                    panel.update(cx, |panel, cx| panel.focus_thread(thread, cx));
                                }
                            },
                            _ => this.review_task_for_merge(space, cx),
                        }
                    }))))
            .child(self.render_side_toggles(index, cx))
            .child(div().id(("task-expand", index)).cursor_pointer().text_color(self.theme.fg2).child("⤢")
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    this.chrome.stage_columns = 1; this.switch_project(index, window, cx); cx.notify();
                })))
            .child(div().id(("task-menu", index)).cursor_pointer().text_color(self.theme.fg2).child("⋯")
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| this.open_fleet_cell_menu(cell, event.position, cx))));
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(7.))
            .px(px(10.))
            .py(px(6.))
            .border_b_1()
            .border_color(self.theme.border)
            .child(div().size(px(7.)).rounded_full().bg(slot.color))
            .child(div().flex_1().min_w(px(72.)).child(title))
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(10.))
                    .text_color(self.theme.fg2)
                    .child(SharedString::from(format!(
                        "⎇ {}",
                        slot.branch.as_deref().unwrap_or("")
                    ))),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(9.))
                    .text_color(self.theme.fg2)
                    .child(SharedString::from(i18n::t!(phase_key))),
            )
            .child(actions)
            .into_any_element()
    }
}
