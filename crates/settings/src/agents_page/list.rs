use super::*;
use crate::rows::agent_logo;
use gpui::{Div, FontWeight, MouseButton};

impl SettingsView {
    // ── list ─────────────────────────────────────────────────────────────────────

    /// The assessment for this machine (`None` while checking login or if not yet read).
    fn local_readiness(
        &self,
        agent: &acp_client::Agent,
        overrides: &BTreeMap<String, acp_client::AgentOverride>,
    ) -> Option<AgentReadiness> {
        if self.checking_agents {
            return None;
        }
        let facts = self.local_facts.as_ref()?;
        let login = agent.builtin().and_then(|kind| {
            let index = acp_client::AGENTS
                .iter()
                .position(|known| known.id == kind.id)?;
            self.auth_states.get(index).copied()
        });
        Some(acp_client::readiness::assess(
            agent,
            facts,
            login,
            overrides.get(agent.id()),
            self.registry.as_deref(),
        ))
    }

    /// The assessment on this machine (treated as disabled if `enabled` is false).
    fn assessment(&self, enabled: bool, local: Option<&AgentReadiness>) -> Assessment {
        if !enabled {
            return Assessment::Disabled;
        }
        local
            .cloned()
            .map_or(Assessment::Checking, Assessment::Known)
    }

    /// The agent list. Split into **two groups: "usable" and "ready to set up"** (2026-10-19, #69).
    ///
    /// Previously all seven were shown with equal weight on one card, every switch was on, and missing prerequisites were written in internal
    /// jargon like "Required actions: …" — newcomers could not tell which ones worked or what to click first.
    /// Now only usable agents get a switch and a default marker; agents being prepared show numbered steps (✓ for completed ones; a button on just the
    /// next one). Preparing agents other than OpenCode are collapsed under "Other AI agents".
    ///
    /// `page` = the Settings page (role, launch method, host switching) / `false` = first-run guide (this machine only;
    /// preparing rows can be expanded to see steps, but detailed settings are hidden, UI-SPEC §12).
    pub(crate) fn agents_list(
        &self,
        settings: &Settings,
        page: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let catalog = agent_catalog(cx);
        let overrides = builtin_overrides(settings);
        // ★ marks "the agent a new thread will actually use", whether chosen by the user or automatically selected.
        let default = DefaultMark {
            agent: crate::resolve_default_agent(
                settings,
                &catalog,
                &acp_client::authenticated_agent_labels(),
            ),
            automatic: crate::default_agent_is_automatic(settings, &catalog),
        };
        let environment = StepEnvironment::detect();
        let mut usable: Vec<(usize, acp_client::Agent, Option<AgentReadiness>)> = Vec::new();
        let mut setup: Vec<(usize, acp_client::Agent, Option<AgentReadiness>)> = Vec::new();
        for (index, agent) in catalog.agents().into_iter().enumerate() {
            let local = self.local_readiness(&agent, &overrides);
            // Groups are based on whether it runs on this host, regardless of enablement (even a disabled agent
            // appears in the "usable" group with its switch off, if it runs).
            let known = match self.assessment(true, local.as_ref()) {
                Assessment::Known(found) => Some(found),
                _ => None,
            };
            match &known {
                Some(found) if is_usable(&found.readiness) => usable.push((index, agent, known)),
                _ => setup.push((index, agent, known)),
            }
        }
        // The preset (OpenCode) leads its group; the rest keep catalog order.
        usable.sort_by_key(|(_, agent, _)| !is_preset(agent));
        setup.sort_by_key(|(_, agent, _)| !is_preset(agent));
        let checking = usable.is_empty() && setup.iter().any(|(_, _, known)| known.is_none());
        let hidden = setup
            .iter()
            .filter(|(_, agent, _)| !is_featured(agent))
            .count();
        let show_all = self.show_more_agents || hidden == 0;
        let card = |rows: Vec<gpui::AnyElement>| {
            let mut list = div()
                .flex()
                .flex_col()
                .rounded(px(9.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border);
            for (position, row) in rows.into_iter().enumerate() {
                list = list.child(
                    div()
                        .when(position > 0, |row| {
                            row.border_t_1().border_color(theme.border)
                        })
                        .child(row),
                );
            }
            list
        };
        let heading = |text: String| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg1)
                .child(SharedString::from(text))
        };
        let usable_rows: Vec<gpui::AnyElement> = usable
            .iter()
            .map(|(index, agent, known)| {
                self.agent_row(
                    *index,
                    agent,
                    settings,
                    &default,
                    &overrides,
                    page,
                    AgentGroup::Usable,
                    known.as_ref(),
                    &environment,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let setup_rows: Vec<gpui::AnyElement> = setup
            .iter()
            .filter(|(_, agent, _)| show_all || is_featured(agent))
            .map(|(index, agent, known)| {
                self.agent_row(
                    *index,
                    agent,
                    settings,
                    &default,
                    &overrides,
                    page,
                    AgentGroup::Setup,
                    known.as_ref(),
                    &environment,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let empty_text = if checking {
            i18n::t!("settings.agent_status_checking")
        } else {
            i18n::t!("settings.agents_usable_empty")
        };
        // Everything in "Set up" can be hidden behind "Show other AI agents"; render no heading or
        // empty card in that case.
        let show_setup = !setup_rows.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading(i18n::t!("settings.agents_usable_heading")))
            .child(if usable_rows.is_empty() {
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .child(SharedString::from(empty_text))
            } else {
                card(usable_rows)
            })
            .when(show_setup, |list| {
                list.child(
                    div()
                        .pt(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(heading(i18n::t!("settings.agents_setup_heading")))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("settings.agents_setup_sub"))),
                        ),
                )
                .child(card(setup_rows))
            })
            .when(hidden > 0, |list| {
                let text = if self.show_more_agents {
                    i18n::t!("settings.agents_show_less")
                } else {
                    i18n::t!("settings.agents_show_more", "n" => hidden)
                };
                list.child(
                    div().flex().child(
                        self.detail_link(("agents-show-more", 0), text)
                            .text_size(px(11.))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| {
                                    view.show_more_agents = !view.show_more_agents;
                                    cx.notify();
                                }),
                            ),
                    ),
                )
            })
    }

    /// One row (header + expanded content if open). `known` is the assessment on this host (`None` if not yet read).
    #[allow(clippy::too_many_arguments)]
    fn agent_row(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        settings: &Settings,
        default: &DefaultMark,
        overrides: &BTreeMap<String, acp_client::AgentOverride>,
        page: bool,
        group: AgentGroup,
        known: Option<&AgentReadiness>,
        environment: &StepEnvironment,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let id = SharedString::from(agent.id().to_string());
        let enabled = settings.agent_enabled(agent.id());
        let usable_group = group == AgentGroup::Usable;
        // Do not mark a preparing agent as default (even if the automatic default points to it, it is unusable).
        let is_default = usable_group && default.agent.as_ref() == Some(agent);
        let default_text = if default.automatic {
            i18n::t!("settings.is_default_auto")
        } else {
            i18n::t!("settings.is_default")
        };
        let is_captain = settings.captain_agent.as_deref() == Some(agent.label());
        let local = self.local_readiness(agent, overrides);
        let assessment = self.assessment(enabled, local.as_ref());
        // Preparing rows can be expanded even in the first-run guide (to see steps). Usable rows expand only on the Settings page.
        // Also allow expanding a usable row that is logging in in the background during the first-run guide (to show the code input field).
        let has_job = agent
            .builtin()
            .is_some_and(|kind| self.agent_job(kind.id).is_some());
        let openable = page || !usable_group || has_job;
        let expanded = openable && self.expanded_agent.as_ref() == Some(&id);
        let steps = match (group, known) {
            (AgentGroup::Setup, Some(found)) => setup_steps(agent, found, environment),
            _ => Vec::new(),
        };
        let next_step = steps.iter().position(|step| !step.done);
        let badge = |text: String, accent: bool| {
            div()
                .flex_none()
                .px(px(6.))
                .rounded(px(4.))
                .text_size(px(10.5))
                .when(accent, |badge| {
                    badge.bg(self.accent.alpha(0.16)).text_color(self.accent)
                })
                .when(!accent, |badge| badge.bg(theme.bg3).text_color(theme.fg1))
                .child(SharedString::from(text))
        };
        let (icon, monogram, brand) = agent.brand();
        // Second line: status for usable rows; for preparing rows, background progress or "usable in N steps".
        let job_status = agent.builtin().and_then(|kind| self.agent_job_status(kind));
        let status = match (group, next_step) {
            (_, _) if job_status.is_some() => div()
                .text_size(px(11.))
                .text_color(theme.fg0)
                .children(job_status.map(SharedString::from))
                .into_any_element(),
            (AgentGroup::Setup, Some(next)) => div()
                .text_size(px(11.))
                .text_color(theme.fg1)
                .child(SharedString::from(i18n::t!(
                    "settings.agent_setup_remaining",
                    "n" => steps.len() - next
                )))
                .into_any_element(),
            _ => self.status_line(&assessment),
        };
        // Third line (preparing built-ins only): which AI it is and which account it uses.
        let about = (!usable_group)
            .then(|| agent.builtin().map(agent_about))
            .flatten();
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(agent.label().to_string())),
                    )
                    // Built-ins do not show a kind ("Standard" is meaningless to users). Only show it for added agents.
                    .when(agent.custom().is_some(), |line| {
                        line.child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                            SharedString::from(kind_text(agent, self.registry.as_deref())),
                        ))
                    })
                    .when(is_default, |line| {
                        line.child(badge(default_text.clone(), true))
                    })
                    .when(is_captain && page && usable_group, |line| {
                        line.child(badge(i18n::t!("settings.is_captain"), false))
                    }),
            )
            .child(status)
            // Truncate the description to one line (do not wrap into many lines in the narrow Settings page).
            .when_some(about, |text, about| {
                text.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(about)),
                )
            });
        let action = match (group, next_step) {
            (AgentGroup::Usable, _) => self.header_action(index, agent, &assessment, cx),
            (AgentGroup::Setup, Some(next)) if !expanded => {
                self.step_button(("agent-next-step", index), agent, &steps[next], cx)
            }
            _ => None,
        };
        let agent_id = id.clone();
        // Switches only on usable rows (preparing agents cannot be used, so on/off would be meaningless).
        let switch = usable_group.then(|| {
            self.switch(("agent-enabled", index), enabled)
                .flex_none()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        cx.stop_propagation();
                        view.toggle_agent_enabled(&agent_id, cx);
                    }),
                )
        });
        let toggle_id = id.clone();
        let header = div()
            .id(("agent-row", index))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(openable, |header| {
                header.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.toggle_agent_details(&toggle_id, cx)
                    }),
                )
            })
            .child(
                div()
                    .flex_none()
                    .when(!enabled || !usable_group, |logo| logo.opacity(0.55))
                    .child(agent_logo(icon, monogram, brand)),
            )
            .child(text)
            .children(action)
            .when(openable, |header| {
                header.child(
                    div()
                        .flex_none()
                        .w(px(14.))
                        .flex()
                        .justify_center()
                        .text_size(px(13.))
                        .text_color(theme.fg2)
                        .child(if expanded { "⌄" } else { "›" }),
                )
            })
            .children(switch);
        let mut row = div().flex().flex_col().child(header);
        if !expanded {
            return row;
        }
        let default_role = DefaultRole {
            badge: is_default.then_some(default_text.as_str()),
            // An automatically selected default can also be pinned with "Make default" (so adding others will not change it).
            can_pin: !is_default || default.automatic,
        };
        if usable_group {
            // Even for a usable row, if login is in progress in the background, show that first (from unverified login to "Log in").
            if let Some(job) = agent
                .builtin()
                .and_then(|kind| self.agent_job_view(index, kind, cx))
            {
                row = row.child(
                    div()
                        .pl(px(DETAILS_INSET))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(job),
                );
            }
            // In the first-run guide, do not show details of usable rows (role, launch method, …), UI-SPEC §12.
            if !page {
                return row;
            }
            return row.child(self.agent_details(
                index,
                agent,
                settings,
                enabled,
                default_role,
                is_captain,
                local.as_ref(),
                known,
                cx,
            ));
        }
        // Expanded content of a preparing row: steps → (Settings page only) detailed settings.
        row = row.child(self.setup_steps_view(index, agent, &steps, known, cx));
        if page {
            let open = self.agent_advanced_open;
            row = row.child(
                div().pl(px(DETAILS_INSET)).pb(px(10.)).flex().child(
                    self.detail_link(
                        ("agent-advanced", index),
                        if open {
                            i18n::t!("settings.agent_advanced_hide")
                        } else {
                            i18n::t!("settings.agent_advanced_show")
                        },
                    )
                    .text_size(px(11.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            cx.stop_propagation();
                            view.agent_advanced_open = !view.agent_advanced_open;
                            cx.notify();
                        }),
                    ),
                ),
            );
            if open {
                row = row.child(self.agent_details(
                    index,
                    agent,
                    settings,
                    enabled,
                    default_role,
                    is_captain,
                    local.as_ref(),
                    known,
                    cx,
                ));
            }
        }
        row
    }

    /// Expand / collapse a row (only one open at a time, remembered in the view). Opening another row collapses detailed settings.
    pub(crate) fn toggle_agent_details(&mut self, agent_id: &SharedString, cx: &mut Context<Self>) {
        self.expanded_agent = if self.expanded_agent.as_ref() == Some(agent_id) {
            None
        } else {
            Some(agent_id.clone())
        };
        self.agent_advanced_open = false;
        cx.notify();
    }
    // ── development (isolated offscreen capture) ──────────────────────────────────

    /// Development: jump to a step of the first-run guide (`agents` / `command` / `folder`); `finish` completes it.
    #[cfg(debug_assertions)]
    pub fn debug_onboarding(&mut self, step: &str, cx: &mut Context<Self>) {
        self.onboarding_step = match step {
            "command" => crate::OnboardingStep::Command,
            "folder" => crate::OnboardingStep::Folder,
            "finish" => {
                self.onboarding_step = crate::OnboardingStep::Folder;
                self.advance_onboarding(cx);
                return;
            }
            _ => crate::OnboardingStep::Agents,
        };
        cx.notify();
    }

    /// Development: expand a row on the AI Agents page (collapse if `agent_id` is empty).
    #[cfg(debug_assertions)]
    pub fn debug_expand_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.select_page(SettingsPage::Agents, cx);
        self.expanded_agent =
            (!agent_id.is_empty()).then(|| SharedString::from(agent_id.to_string()));
        // Also expand the collapsed "Other AI agents" group so its rows can be opened.
        if !agent_id.is_empty() && !FEATURED_AGENTS.contains(&agent_id) {
            self.show_more_agents = true;
        }
        cx.notify();
    }
}
