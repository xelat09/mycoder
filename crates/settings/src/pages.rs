//! Settings page navigation, search, and the page container (nav + right pane).

use super::*;
use gpui::{Div, FontWeight, MouseButton, Role};

/// Settings search (O27): split the query on whitespace; a match requires **every word** to appear
/// in one of the `haystacks`. Case-insensitive (`Auto save` and `auto` both match).
pub(crate) fn search_matches(query: &str, haystacks: &[&str]) -> bool {
    let haystack = haystacks.join("\n").to_lowercase();
    let mut words = query.split_whitespace().peekable();
    words.peek().is_some() && words.all(|word| haystack.contains(&word.to_lowercase()))
}

impl SettingsView {
    /// Whether a search is active (the query contains non-whitespace characters).
    pub(crate) fn searching(&self) -> bool {
        !self.search_query.trim().is_empty()
    }

    /// While searching, check whether this row matches the query and count it if so. When not
    /// searching, always show it. `keywords` are extra words to match besides the label and subtitle
    /// (settings.json keys, choice names).
    pub(crate) fn search_admits(&self, keywords: &[&str], label: &str, sub: Option<&str>) -> bool {
        if !self.searching() {
            return true;
        }
        let mut haystacks = vec![label, sub.unwrap_or("")];
        haystacks.extend_from_slice(keywords);
        let admitted = search_matches(&self.search_query, &haystacks);
        if admitted {
            self.search_hits.set(self.search_hits.get() + 1);
        }
        admitted
    }

    /// Clear the search (✕ or when a page is selected).
    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_plain_text("", cx));
        self.search_query.clear();
        cx.notify();
    }

    /// Open a page from search results or the nav. If searching, clear the search first and then go
    /// to that page.
    pub(crate) fn open_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if self.searching() {
            self.clear_search(cx);
        }
        self.select_page(page, cx);
    }
    /// Open the "AI Agents" page (the destination of Fleet's Captain row "Appoint").
    pub fn show_agents_page(&mut self, cx: &mut Context<Self>) {
        self.select_page(SettingsPage::Agents, cx);
    }
    // ── Page container (left nav + page pane) ─────────────────────────────────────

    /// A nav row was pressed. **Page selection is not persisted** ([`SettingsPage`]).
    /// For development (offscreen checks): open a specified page, e.g. `"prefs"` / `"mcp"` /
    /// `"agents"`.
    #[cfg(debug_assertions)]
    pub fn debug_select_page(&mut self, page: &str, cx: &mut Context<Self>) {
        let page = match page {
            "prefs" => SettingsPage::Preferences,
            "connections" => SettingsPage::Connections,
            "mcp" => SettingsPage::Mcp,
            "appearance" => SettingsPage::Appearance,
            _ => SettingsPage::Agents,
        };
        self.select_page(page, cx);
    }

    pub(crate) fn select_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            // A different page means a different control list: start its selection at the top.
            self.focus.page_changed();
            cx.notify();
        }
    }

    /// Section heading (bold label + subtitle), the counterpart that uses the same key as the nav
    /// label.
    pub(crate) fn section_heading(&self, title: String, sub: Option<String>) -> Div {
        let theme = self.theme.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(title)),
            )
            .when_some(sub, |element, sub| {
                element.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(sub)),
                )
            })
    }

    /// Left nav (table of contents for pages). **Does not scroll**, so your location is always
    /// visible (UI-SPEC §12).
    pub(crate) fn nav_column(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let enabled = self
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .count();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_none()
            .w(px(184.))
            .h_full()
            .px(px(12.))
            .py(px(24.))
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .px(px(8.))
                    .pb(px(10.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("settings.title"))),
            )
            .child(self.search_box(cx));
        let searching = self.searching();
        for (index, page) in SettingsPage::ALL.iter().enumerate() {
            let page = *page;
            let selected = !searching && self.page == page;
            // Keyboard stop for this nav row (ring drawn when it is the nav selection).
            let focused = self.nav_stop(page);
            // Only MCP gets an "enabled/total" suffix, so its state is visible without opening it.
            let badge = (page == SettingsPage::Mcp)
                .then(|| {
                    let (connected, connectors_on) = self.connector_counts(&get(cx));
                    let total = self.mcp_servers.len() + connected;
                    (total > 0).then(|| format!("{}/{total}", enabled + connectors_on))
                })
                .flatten();
            column = column.child(
                self.focus_ring(
                    focused,
                    div()
                        .id(("settings-nav", index))
                        .role(Role::Button)
                        .aria_label(i18n::t!(page.heading_key()))
                        .aria_selected(selected)
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .text_size(px(12.5))
                        // Keep a transparent 2px line even when unselected so text doesn't shift when
                        // selected.
                        .border_l_2()
                        .border_color(if selected {
                            accent
                        } else {
                            gpui::transparent_black()
                        })
                        .when(selected, |element| {
                            element.bg(theme.bg3).text_color(theme.fg0)
                        })
                        .when(!selected, |element| {
                            element
                                .text_color(theme.fg1)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(SharedString::from(i18n::t!(page.heading_key()))),
                        )
                        .when_some(badge, |element, badge| {
                            element.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(badge)),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| view.open_page(page, cx)),
                        ),
                ),
            );
        }
        column
    }

    /// Search field at the top of the nav (O27). Typing turns the right pane into matching settings
    /// across all pages; ✕ clears it.
    fn search_box(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let blank = self.search_query.is_empty();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .mb(px(8.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    // Without a height it collapses to one row and the text disappears (same as the
                    // transcript search field).
                    .h(px(18.))
                    .child(self.search.clone())
                    .when(blank, |field| {
                        field.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .left(px(1.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("settings.search_placeholder"))),
                        )
                    }),
            )
            .when(!blank, |row| {
                row.child(
                    div()
                        .id("settings-search-clear")
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child("✕")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.clear_search(cx)),
                        ),
                )
            })
    }

    /// Contents of the selected page. One page = one section (only the Agents page also includes
    /// the `mycodercli` command and Skills).
    pub(crate) fn page_body(
        &self,
        page: SettingsPage,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        match page {
            SettingsPage::Agents => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(self.section_heading(i18n::t!("settings.agents_heading"), None))
                        .child(self.agents_list(settings, cx))
                        // Add from the whole registry (H2).
                        .child(self.add_agent_row(cx))
                        .child(self.permission_default_rows(settings, cx)),
                )
                // Place the `mycodercli` command right after the installation items (agent CLIs).
                // Unsupported on Windows through the W phase, so hide the whole section there.
                .when(cli_shim::supported(), |element| {
                    element.child(self.cli_section(cx))
                })
                // Instruction files agents read (SKILL.md). After `mycodercli`, the order is "teach
                // mycoder to the agent".
                .child(self.skills_section(cx)),
            SettingsPage::Connections => self.connections_section(settings, cx),
            SettingsPage::Mcp => self.mcp_section(cx),
            SettingsPage::Appearance => self.appearance_section(settings, cx),
            SettingsPage::Preferences => self.preferences_section(settings, cx),
        }
    }

    /// Search result groups (O27): in nav order, the matching pages, their contents (for pages
    /// matched row by row), and match counts. Row-matched pages show the real rows (so you can switch
    /// right there); non-matching rows are already removed from the layout. Other pages are matched
    /// by name and subtitle, with no contents shown.
    pub(crate) fn search_sections(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Vec<(SettingsPage, Option<Div>, usize)> {
        let mut sections = Vec::new();
        for page in SettingsPage::ALL {
            if page.searches_rows() {
                self.search_hits.set(0);
                let body = self.page_body(page, settings, cx);
                let hits = self.search_hits.get();
                if hits > 0 {
                    sections.push((page, Some(body), hits));
                }
            } else {
                let heading = i18n::t!(page.heading_key());
                let sub = page.sub_key().map(|key| i18n::t!(key)).unwrap_or_default();
                if search_matches(&self.search_query, &[&heading, &sub]) {
                    sections.push((page, None, 1));
                }
            }
        }
        sections
    }

    /// Right pane while searching: match count → per page "page name ›" (click to open that page)
    /// plus matching rows.
    pub(crate) fn search_results(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let sections = self.search_sections(settings, cx);
        let total: usize = sections.iter().map(|(_, _, hits)| hits).sum();
        let mut results = div().flex().flex_col().gap(px(18.)).child(
            div()
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(SharedString::from(if total == 0 {
                    i18n::t!("settings.search_none")
                } else {
                    i18n::t!("settings.search_count", "count" => total)
                })),
        );
        for (index, (page, body, _)) in sections.into_iter().enumerate() {
            let link = div()
                .id(("settings-search-page", index))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(i18n::t!(page.heading_key())))
                .child(div().text_color(theme.fg2).child("›"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.open_page(page, cx)),
                );
            results = results.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(link)
                    .children(body),
            );
        }
        results
    }
}
