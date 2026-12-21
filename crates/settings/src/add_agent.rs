//! Add an agent (H2, issue #38). From "＋ Add Agent" below the Settings › AI Agents list,
//! browse all entries in the public ACP registry by name, description, distribution (binary / npx / uvx), and supported OS, search, and
//! add one. Adding writes `{"type": "registry", "name": …}` to `agent_servers.<registry id>` in settings.json
//! (no new keys are created). Added agents appear in the list; enable/disable, default, and launch changes are
//! handled on the same row as built-ins (`agent_launch`).
//!
//! Opening the dialog only **reads the cache** (no network access). If the cache is missing or
//! stale, "Fetch" / "Refresh" goes to the network only when the user asks (the only destination is the registry URL
//! defined by `acp_client::registry`).

use super::*;
use crate::rows::agent_logo;
use gpui::Focusable as _;
use gpui::{Div, FontWeight, MouseButton, Role};
use std::sync::Arc;

/// The open "Add Agent" dialog.
pub(crate) struct AddAgentDialog {
    pub(crate) search: Entity<EditorView>,
    /// Copy of the search term (updated on each keystroke).
    pub(crate) query: String,
    /// Whether a refresh is in progress (prevents repeated clicks; shows "Fetching…").
    pub(crate) fetching: bool,
    /// Most recent refresh failure.
    pub(crate) fetch_error: Option<SharedString>,
    _search_subscription: gpui::Subscription,
}

/// Display name for an OS/arch (turns the registry key `darwin-aarch64` into human-readable text).
fn platform_summary(agent: &acp_client::registry::RegistryAgent) -> String {
    use acp_client::registry::DistributionKind;
    let kinds = agent.kinds();
    // npx / uvx are OS-independent (they only need node / uv).
    if kinds.contains(&DistributionKind::Npx) || kinds.contains(&DistributionKind::Uvx) {
        return i18n::t!("settings.add_agent_os_any");
    }
    let platforms = agent.binary_platforms();
    let mut parts = Vec::new();
    for (os, label) in [
        ("darwin", "macOS"),
        ("linux", "Linux"),
        ("windows", "Windows"),
    ] {
        let archs: Vec<&str> = platforms
            .iter()
            .filter_map(|platform| platform.strip_prefix(os)?.strip_prefix('-'))
            .map(|arch| match arch {
                "aarch64" => "arm64",
                "x86_64" => "x64",
                other => other,
            })
            .collect();
        match archs.len() {
            0 => {}
            // When both are present, show only the OS (listing archs just adds noise).
            2.. => parts.push(label.to_string()),
            _ => parts.push(format!("{label}（{}）", archs.join(", "))),
        }
    }
    i18n::t!("settings.add_agent_os", "os" => parts.join(" · "))
}

/// Notes about usability on this machine (known before adding) and whether it needs attention (`true` = shown in fg1).
/// Binary distributions always show whether a checksum is available (if not: "No verification value available", H2-b).
fn plan_note(
    result: &Result<acp_client::LaunchPlan, acp_client::LaunchError>,
) -> Option<(String, bool)> {
    match result {
        Ok(acp_client::LaunchPlan::Binary { verified: true, .. }) => {
            Some((i18n::t!("settings.add_agent_sha256"), false))
        }
        Ok(acp_client::LaunchPlan::Binary {
            verified: false, ..
        }) => Some((i18n::t!("settings.add_agent_no_sha256"), true)),
        Ok(_) => None,
        Err(error) => Some((launch_problem_text(error), true)),
    }
}

/// Turn a launch failure reason into human-readable text (same wording in the settings row and the add dialog).
pub(crate) fn launch_problem_text(error: &acp_client::LaunchError) -> String {
    match error {
        acp_client::LaunchError::NotInRegistry { id } => {
            i18n::t!("settings.custom_not_in_registry", "id" => id)
        }
        acp_client::LaunchError::NoDistribution { platform } => i18n::t!(
            "settings.custom_no_distribution",
            "platform" => platform.as_deref().unwrap_or("?")
        ),
        acp_client::LaunchError::NeedsNode => i18n::t!("settings.custom_needs_node"),
        acp_client::LaunchError::NeedsUv => i18n::t!("settings.custom_needs_uv"),
        acp_client::LaunchError::NotDeployed => i18n::t!("settings.custom_not_deployed"),
        acp_client::LaunchError::Deploy(error) => {
            i18n::t!("settings.custom_deploy_failed", "reason" => error.to_string())
        }
    }
}

impl SettingsView {
    /// "＋ Add Agent": open the dialog with focus in the search field. Uses the local registry copy.
    pub(crate) fn open_add_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let accent = self.accent;
        let search = cx.new(|cx| EditorView::plain(theme, accent, true, cx));
        let subscription = cx.observe(&search, |view, search, cx| {
            let query = search.read(cx).plain_text();
            if let Some(dialog) = view.add_agent.as_mut() {
                if dialog.query != query {
                    dialog.query = query;
                    cx.notify();
                }
            }
        });
        window.focus(&search.read(cx).focus_handle(cx), cx);
        if self.registry.is_none() {
            self.registry = acp_client::registry::load_cached().map(Arc::new);
        }
        self.add_agent = Some(AddAgentDialog {
            search,
            query: String::new(),
            fetching: false,
            fetch_error: None,
            _search_subscription: subscription,
        });
        cx.notify();
    }

    /// For development (offscreen verification): open "Add Agent" on the AI Agents page and enter a search term.
    #[cfg(debug_assertions)]
    pub fn debug_open_add_agent(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_page(SettingsPage::Agents, cx);
        self.open_add_agent(window, cx);
        if let Some(search) = self.add_agent.as_ref().map(|dialog| dialog.search.clone()) {
            search.update(cx, |search, cx| search.set_plain_text(query, cx));
        }
    }

    pub(crate) fn close_add_agent(&mut self, cx: &mut Context<Self>) {
        if self.add_agent.take().is_some() {
            cx.notify();
        }
    }

    /// "Open settings.json" from the Add Agent dialog (the mouse link and the keyboard stop share
    /// this).
    pub(crate) fn open_settings_json_from_dialog(&mut self, cx: &mut Context<Self>) {
        self.close_add_agent(cx);
        cx.emit(SettingsViewEvent::OpenSettingsJson);
    }

    /// "Fetch" / "Refresh": fetch the registry and write it to the cache (in the background, only when the user asks).
    pub(crate) fn fetch_registry(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.add_agent.as_mut() else {
            return;
        };
        if dialog.fetching {
            return;
        }
        dialog.fetching = true;
        dialog.fetch_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { acp_client::registry::fetch_and_cache() })
                .await;
            let updated = view.update(cx, |view, cx| {
                match result {
                    Ok(registry) => {
                        view.registry = Some(Arc::new(registry));
                        if let Some(dialog) = view.add_agent.as_mut() {
                            dialog.fetching = false;
                        }
                    }
                    Err(error) => {
                        if let Some(dialog) = view.add_agent.as_mut() {
                            dialog.fetching = false;
                            dialog.fetch_error = Some(SharedString::from(i18n::t!(
                                "settings.add_agent_fetch_failed",
                                "reason" => format!("{error:#}")
                            )));
                        }
                    }
                }
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("Could not return the registry fetch result to the UI: {error:#}");
            }
        })
        .detach();
    }

    /// "Add": write `{"type": "registry", "name": …}` to `agent_servers.<id>` and add the agent to the enabled list
    /// (`enabled_agents`) so a newly added agent isn't left disabled. Keep the dialog open
    /// (so more agents can be added).
    pub(crate) fn add_registry_agent(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let setting = settings_core::AgentServerSetting::Registry {
            name: Some(name.to_string()),
            env: Default::default(),
        };
        let result = set_agent_server(cx, id, Some(&setting));
        let failed = result.is_err();
        self.report_save(result, cx);
        if !failed && !get(cx).agent_enabled(id) {
            let next = toggled_enabled_agents(&get(cx).enabled_agents, id);
            let result = set_user_value(cx, "enabled_agents", serde_json::json!(next));
            self.report_save(result, cx);
        }
        cx.notify();
    }

    /// The "＋ Add Agent" row below the list (button plus a one-line hint).
    pub(crate) fn add_agent_row(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let focused = self.focus_run(|view, window, cx| view.open_add_agent(window, cx));
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                self.focus_ring(
                    focused,
                    div()
                        .id("add-agent-open")
                        .role(Role::Button)
                        .aria_label(i18n::t!("settings.agents_add"))
                        .flex_none()
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("settings.agents_add")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| view.open_add_agent(window, cx)),
                        ),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.agents_add_hint"))),
            )
    }

    /// One row (name, version, distribution, description, supported OS, license, notes for this machine, and actions on the right).
    fn add_agent_entry(
        &self,
        index: usize,
        agent: &acp_client::registry::RegistryAgent,
        registry: &acp_client::registry::Registry,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let builtin = acp_client::custom::builtin_for_registry_id(&agent.id);
        let added = builtin.is_none() && settings.agent_servers.contains_key(&agent.id);
        let probe = acp_client::CustomAgent {
            id: agent.id.clone(),
            label: agent.name.clone(),
            launch: acp_client::CustomLaunch::Registry {
                env: Default::default(),
            },
        };
        let plan = probe.plan(Some(registry));
        let unusable = matches!(plan, Err(acp_client::LaunchError::NoDistribution { .. }));
        let chip = |kind: &str| {
            div()
                .flex_none()
                .px(px(5.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(10.))
                .text_color(theme.fg1)
                .child(SharedString::from(kind.to_string()))
        };
        let mut facts = vec![platform_summary(agent)];
        if let Some(license) = agent
            .license
            .as_deref()
            .filter(|license| !license.is_empty())
        {
            facts.push(i18n::t!("settings.add_agent_license", "license" => license));
        }
        let action: gpui::AnyElement = if let Some(kind) = builtin {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(
                    i18n::t!("settings.add_agent_builtin", "agent" => kind.label),
                ))
                .into_any_element()
        } else if added {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.add_agent_added")))
                .into_any_element()
        } else if unusable {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.add_agent_unusable")))
                .into_any_element()
        } else {
            let (id, name) = (agent.id.clone(), agent.name.clone());
            let key_id = id.clone();
            let key_name = name.clone();
            let focused =
                self.focus_run(move |view, _, cx| view.add_registry_agent(&key_id, &key_name, cx));
            self.focus_ring(
                focused,
                div()
                    .id(("add-agent", index))
                    .role(Role::Button)
                    .aria_label(format!("{} {name}", i18n::t!("settings.add_agent_add")))
                    .flex_none()
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(SharedString::from(i18n::t!("settings.add_agent_add")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.add_registry_agent(&id, &name, cx)
                        }),
                    ),
            )
            .into_any_element()
        };
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(7.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .child(agent_logo(
                None,
                acp_client::custom::monogram_for(&agent.name),
                acp_client::custom::CUSTOM_BRAND_COLOR,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(agent.name.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(agent.version.clone())),
                            )
                            .children(agent.kinds().into_iter().map(|kind| chip(kind.as_str()))),
                    )
                    .when(!agent.description.is_empty(), |column| {
                        column.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.fg1)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(SharedString::from(agent.description.clone())),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(facts.join(" · "))),
                    )
                    .when_some(
                        plan_note(&plan).filter(|_| builtin.is_none() && !unusable),
                        |column, (note, notable)| {
                            column.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(if notable { theme.fg1 } else { theme.fg2 })
                                    .child(SharedString::from(note)),
                            )
                        },
                    ),
            )
            .child(action)
    }

    /// The "Add Agent" dialog (centered over the settings surface, 640 wide, max height 640, scrollable content).
    pub(crate) fn render_add_agent(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.add_agent.as_ref()?;
        let theme = self.theme.clone();
        let registry = self.registry.clone();
        let blank = dialog.query.is_empty();
        let found: Vec<&acp_client::registry::RegistryAgent> = registry
            .as_deref()
            .map(|registry| registry.search(&dialog.query))
            .unwrap_or_default();
        let link = |id: &'static str, label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .flex_none()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let header = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(i18n::t!("settings.add_agent_title"))),
                    )
                    .when(registry.is_some(), |row| {
                        let label = if dialog.fetching {
                            i18n::t!("settings.add_agent_fetching")
                        } else {
                            i18n::t!("settings.add_agent_refresh")
                        };
                        let focused =
                            self.focus_run(|view, _, cx| view.fetch_registry(cx));
                        row.child(self.focus_ring(
                            focused,
                            link("add-agent-refresh", label).on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| view.fetch_registry(cx)),
                            ),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.add_agent_sub",
                        "count" => registry.as_ref().map(|registry| registry.agents.len()).unwrap_or(0)
                    ))),
            );
        let search_box = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .child(dialog.search.clone())
                    .when(blank, |field| {
                        field.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .left(px(1.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("settings.add_agent_search"))),
                        )
                    }),
            );
        let body: gpui::AnyElement = match registry.as_deref() {
            None => {
                let label = if dialog.fetching {
                    i18n::t!("settings.add_agent_fetching")
                } else {
                    i18n::t!("settings.add_agent_fetch")
                };
                let focused = self.focus_run(|view, _, cx| view.fetch_registry(cx));
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .py(px(12.))
                    .child(div().text_size(px(12.)).text_color(theme.fg1).child(
                        SharedString::from(i18n::t!("settings.add_agent_no_registry")),
                    ))
                    .child(
                        self.focus_ring(
                            focused,
                            div()
                                .id("add-agent-fetch")
                                .role(Role::Button)
                                .aria_label(label.clone())
                                .px(px(10.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .text_size(px(11.5))
                                .text_color(theme.fg1)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                .child(SharedString::from(label))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, _, _window, cx| view.fetch_registry(cx)),
                                ),
                        ),
                    )
                    .into_any_element()
            }
            Some(_) if found.is_empty() => div()
                .py(px(12.))
                .text_size(px(12.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.add_agent_empty")))
                .into_any_element(),
            Some(registry) => {
                let mut list = div().flex().flex_col().gap(px(6.));
                for (index, agent) in found.iter().enumerate() {
                    list = list.child(self.add_agent_entry(index, agent, registry, settings, cx));
                }
                list.into_any_element()
            }
        };
        let card = div()
            .id("add-agent-dialog")
            .role(Role::Dialog)
            .aria_label(i18n::t!("settings.add_agent_title"))
            .w(px(640.))
            .max_h(px(640.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_key_down(
                cx.listener(|view, event: &gpui::KeyDownEvent, _window, cx| {
                    if event.keystroke.key.as_str() == "escape" {
                        view.close_add_agent(cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(search_box)
            .child(
                div()
                    .id("add-agent-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(dialog.fetch_error.clone(), |card, error| {
                card.child(div().text_size(px(11.)).text_color(theme.err).child(error))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!(
                                "settings.add_agent_custom_hint"
                            ))),
                    )
                    .child({
                        let focused =
                            self.focus_run(|view, _, cx| view.open_settings_json_from_dialog(cx));
                        self.focus_ring(
                            focused,
                            link(
                                "add-agent-settings-json",
                                i18n::t!("settings.add_agent_open_settings_json"),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| {
                                    view.open_settings_json_from_dialog(cx)
                                }),
                            ),
                        )
                    })
                    .child({
                        let label = i18n::t!("settings.add_agent_close");
                        let focused = self.focus_run(|view, _, cx| view.close_add_agent(cx));
                        self.focus_ring(
                            focused,
                            div()
                                .id("add-agent-close")
                                .role(Role::Button)
                                .aria_label(label.clone())
                                .flex_none()
                                .px(px(13.))
                                .py(px(5.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.bg1)
                                .text_size(px(12.))
                                .text_color(theme.fg1)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3))
                                .child(SharedString::from(label))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, _, _window, cx| view.close_add_agent(cx)),
                                ),
                        )
                    }),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.close_add_agent(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> acp_client::registry::Registry {
        acp_client::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"amp-acp","name":"Amp","version":"0.9.0","description":"",
               "distribution":{"binary":{
                 "darwin-aarch64":{"archive":"https://example.invalid/a","cmd":"./a"},
                 "darwin-x86_64":{"archive":"https://example.invalid/b","cmd":"./a"},
                 "windows-x86_64":{"archive":"https://example.invalid/c","cmd":"a.exe"}}}},
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"",
               "distribution":{"npx":{"package":"pi-acp@0.0.34"}}}
            ]}"#,
        )
        .expect("can read the sample")
    }

    /// H2-c: on machines without uv, uvx-based entries show "Please install uv".
    #[test]
    fn uvx_agents_ask_for_uv_when_it_is_missing() {
        let note = plan_note(&Err(acp_client::LaunchError::NeedsUv));
        assert_eq!(note, Some((i18n::t!("settings.custom_needs_uv"), true)));
        assert!(i18n::translate("settings.custom_needs_uv").contains("Install uv"));
    }

    /// H2-b: binary entries always show whether a checksum is available (missing ones show "No verification value available" in the warning color).
    #[test]
    fn binaries_say_whether_they_can_be_checked() {
        let verified = Ok(acp_client::LaunchPlan::Binary {
            version: "0.9.0".to_string(),
            deployed: false,
            verified: true,
        });
        assert_eq!(
            plan_note(&verified),
            Some((i18n::t!("settings.add_agent_sha256"), false))
        );
        let unverified = Ok(acp_client::LaunchPlan::Binary {
            version: "0.9.0".to_string(),
            deployed: false,
            verified: false,
        });
        assert_eq!(
            plan_note(&unverified),
            Some((i18n::t!("settings.add_agent_no_sha256"), true))
        );
        assert_eq!(
            plan_note(&Ok(acp_client::LaunchPlan::Npx {
                version: "1".to_string()
            })),
            None
        );
    }

    /// Supported OS summary: binaries are grouped by OS, with an arch in parentheses if only one arch is supported. npx is OS-independent.
    #[test]
    fn platforms_are_summarized_per_os() {
        let registry = registry();
        let amp = registry.agent("amp-acp").expect("exists");
        let summary = platform_summary(amp);
        assert!(summary.contains("macOS"), "{summary}");
        assert!(
            !summary.contains("macOS（"),
            "with both archs, show only the OS: {summary}"
        );
        assert!(summary.contains("Windows（x64）"), "{summary}");
        assert!(!summary.contains("Linux"), "{summary}");
        let pi = registry.agent("pi-acp").expect("exists");
        assert_eq!(platform_summary(pi), i18n::t!("settings.add_agent_os_any"));
    }
}
