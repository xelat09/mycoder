use super::*;
use gpui::{Div, FontWeight, MouseButton, Role, Stateful, Toggled};

/// Sources listed as filter chips (order: **mycoder settings, then the three discovery sources**).
const MCP_SOURCES: [acp_client::mcp::McpSource; 4] = [
    acp_client::mcp::McpSource::Mycoder,
    acp_client::mcp::McpSource::Codex,
    acp_client::mcp::McpSource::ClaudeCode,
    acp_client::mcp::McpSource::Cursor,
];

/// Display name of a source. List keys literally (assembling them dynamically hides forgotten
/// locale entries).
fn mcp_source_label(source: acp_client::mcp::McpSource) -> String {
    match source {
        acp_client::mcp::McpSource::Mycoder => i18n::t!("settings.mcp_source_mycoder"),
        acp_client::mcp::McpSource::Codex => i18n::t!("settings.mcp_source_codex"),
        acp_client::mcp::McpSource::ClaudeCode => i18n::t!("settings.mcp_source_claude"),
        acp_client::mcp::McpSource::Cursor => i18n::t!("settings.mcp_source_cursor"),
    }
}

impl SettingsView {
    // ── MCP servers (tools handed to ACP sessions) ────────────────────────────────

    /// Save one server's on/off state and reload the list (takes effect in the next thread session
    /// opened).
    fn toggle_mcp_server(&mut self, name: String, enabled: bool, cx: &mut Context<Self>) {
        let result = set_mcp_enabled(cx, &name, enabled);
        self.report_save(result, cx);
        self.mcp_servers = mcp_servers(cx);
        cx.notify();
    }

    /// Turn claude.ai connectors on/off for chat (the switch and its keyboard stop share this).
    pub(crate) fn toggle_chat_connectors(&mut self, value: bool, cx: &mut Context<Self>) {
        let result =
            set_nested_user_value(cx, "chat", "connectors", serde_json::Value::Bool(!value));
        self.report_save(result, cx);
        cx.notify();
    }

    /// "MCP Servers" section. Lists servers written in mycoder's settings alongside servers
    /// **discovered** in other tools' configs (Codex CLI / Claude Code / Cursor), with toggles to
    /// enable them.
    ///
    /// ACP leaves "which MCP servers to connect to" up to the client, so only those turned on here
    /// are visible to the agent (the agent's own config file doesn't appear in the session).
    /// Discovered servers default to off so we never start a subprocess or connect to a billable
    /// remote server based on someone else's config.
    pub(crate) fn mcp_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let total = self.mcp_servers.len();
        let enabled_count = self
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .count();
        // claude.ai account connectors enter Claude threads without going through mycoder's list
        // (the sole exception to "only pass what is selected here"). So make them switchable at the
        // very top of this page.
        let settings = get(cx).clone();
        let connectors = settings.claude_ai_connectors;
        let chat_connectors = settings.chat.connectors;
        // Build the controls in visual order so the keyboard order matches the screen:
        // chat switch → claude.ai switch → Services list → filters → MCP server list.
        let chat_row = self.pref_row_with_keywords(
            &["chat.connectors", "gmail"],
            i18n::t!("settings.connectors_chat"),
            Some(i18n::t!("settings.connectors_chat_sub")),
            {
                let focused = self
                    .focus_run(move |view, _, cx| view.toggle_chat_connectors(chat_connectors, cx));
                self.focus_ring(
                    focused,
                    self.switch(
                        ("chat-connectors", 0),
                        chat_connectors,
                        i18n::t!("settings.connectors_chat"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.toggle_chat_connectors(chat_connectors, cx)
                        }),
                    ),
                )
                .into_any_element()
            },
        );
        let claude_row = self.toggle_row(
            "claude_ai_connectors",
            0,
            i18n::t!("settings.connectors_editor"),
            Some(i18n::t!("settings.connectors_editor_sub")),
            connectors,
            cx,
        );
        let connector_services = self.connectors_section(&settings, cx);
        // The filter bar is built before the rows so the keyboard order matches the visual order
        // (filters above the list).
        let filter_bar = (total > 0).then(|| self.mcp_filter_bar(total, enabled_count, cx));
        let mut rows = div().flex().flex_col().gap(px(6.));
        let mut shown = 0usize;
        for (index, server) in self.mcp_servers.iter().enumerate() {
            if !self.mcp_row_visible(server) {
                continue;
            }
            shown += 1;
            let name = server.name.clone();
            let key_name = server.name.clone();
            let enabled = server.enabled;
            let source = mcp_source_label(server.source);
            let control = self
                .focusable(
                    move |view, _, cx| view.toggle_mcp_server(key_name.clone(), !enabled, cx),
                    self.switch(("mcp-server", index), enabled, server.name.clone())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.toggle_mcp_server(name.clone(), !enabled, cx)
                            }),
                        ),
                )
                .into_any_element();
            rows = rows.child(self.pref_row(
                server.name.clone(),
                Some(format!("{source} · {}", server.transport.summary())),
                control,
            ));
        }
        // "No servers at all" (show how to register one) is different from "filter matched
        // nothing", so use different wording.
        if total == 0 || shown == 0 {
            let message = if total == 0 {
                i18n::t!("settings.mcp_empty")
            } else {
                i18n::t!("settings.mcp_filtered_empty")
            };
            rows = rows.child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(message)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(self.section_heading(
                i18n::t!("settings.connectors_heading"),
                Some(i18n::t!("settings.connectors_sub")),
            ))
            // claude.ai connectors are **not a server list** (they are a switch for things that
            // arrive without going through mycoder's settings), so keep them outside the count,
            // filter, and list below.
            .child(chat_row)
            .child(claude_row)
            .child(connector_services)
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("settings.mcp_heading"))),
            )
            // Show the count and filters only when there is at least one item (controls on an empty
            // screen just clutter it).
            .when_some(filter_bar, |element, bar| element.child(bar))
            .child(rows)
            .child(
                // Notes use fg2 (color is only for identification, UI-SPEC §1; don't make this
                // accent).
                div()
                    .px(px(12.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.mcp_note"))),
            )
    }

    /// Whether a row passes the filters (source / enabled only).
    fn mcp_row_visible(&self, server: &acp_client::mcp::McpServerConfig) -> bool {
        self.mcp_filter_source
            .is_none_or(|source| source == server.source)
            && (!self.mcp_filter_enabled_only || server.enabled)
    }

    fn set_mcp_filter_source(
        &mut self,
        source: Option<acp_client::mcp::McpSource>,
        cx: &mut Context<Self>,
    ) {
        self.mcp_filter_source = source;
        cx.notify();
    }

    fn toggle_mcp_filter_enabled_only(&mut self, cx: &mut Context<Self>) {
        self.mcp_filter_enabled_only = !self.mcp_filter_enabled_only;
        cx.notify();
    }

    /// "M of N enabled" plus filter chips. Only sources that actually have at least one item get a
    /// chip (don't show chips that do nothing when pressed).
    fn mcp_filter_bar(&self, total: usize, enabled_count: usize, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let mut chips = div().flex().flex_wrap().items_center().gap(px(4.));
        let all_label = i18n::t!("settings.mcp_filter_all");
        let all_focused = self.focus_run(|view, _, cx| view.set_mcp_filter_source(None, cx));
        chips = chips.child(
            self.focus_ring(
                all_focused,
                self.filter_chip(
                    ("mcp-filter", 0),
                    all_label,
                    self.mcp_filter_source.is_none(),
                ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.set_mcp_filter_source(None, cx)),
            ),
        );
        for (index, source) in MCP_SOURCES.iter().enumerate() {
            let source = *source;
            if !self
                .mcp_servers
                .iter()
                .any(|server| server.source == source)
            {
                continue;
            }
            let focused =
                self.focus_run(move |view, _, cx| view.set_mcp_filter_source(Some(source), cx));
            chips = chips.child(
                self.focus_ring(
                    focused,
                    self.filter_chip(
                        ("mcp-filter", index + 1),
                        mcp_source_label(source),
                        self.mcp_filter_source == Some(source),
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.set_mcp_filter_source(Some(source), cx)
                    }),
                ),
            );
        }
        let enabled_focused = self.focus_run(|view, _, cx| view.toggle_mcp_filter_enabled_only(cx));
        chips = chips.child(
            self.focus_ring(
                enabled_focused,
                self.filter_chip(
                    ("mcp-filter", MCP_SOURCES.len() + 1),
                    i18n::t!("settings.mcp_filter_enabled"),
                    self.mcp_filter_enabled_only,
                ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.toggle_mcp_filter_enabled_only(cx)),
            ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.mcp_count",
                        "total" => total,
                        "enabled" => enabled_count,
                    ))),
            )
            .child(chips)
    }

    /// Filter chip (selected = accent-dim; same styling as the Appearance theme chips).
    fn filter_chip(
        &self,
        id: (&'static str, usize),
        label: String,
        selected: bool,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        let accent = self.accent;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .px(px(9.))
            .py(px(3.))
            .rounded(px(5.))
            .text_size(px(11.5))
            .cursor_pointer()
            .when(selected, |element| {
                element.bg(accent.alpha(0.16)).text_color(accent)
            })
            .when(!selected, |element| {
                element
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            })
            .child(SharedString::from(label))
    }
}
