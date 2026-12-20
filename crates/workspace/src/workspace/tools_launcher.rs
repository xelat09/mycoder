//! tools_launcher — the centered quick-tools gallery (⌘' / ⌘. / statusbar wrench), the one
//! code-actions surface.
//!
//! Everything the old ⌘. popup did happens here, in one searchable tile grid: the LSP code
//! actions (requested at open for the caret line, merged in when the server answers), the
//! in-place editor actions (upper/lowercase, the line utilities — applying to the selection
//! or the whole file), the copy-only tools (each opens its [`ToolModal`]) and the "Ask
//! Agent" rows. Each tile is a badge mark + name on one line (the selected tile's
//! description shows in the footer), grouped by purpose. Groups whose entries do not apply
//! to the current editor drop out via the [`EditorContext`] captured at open time (same
//! signals as the old popup rows: tools and Ask survive anywhere, in-place actions need a
//! writable editor, TRANSFORM needs a selection). Typing filters across names,
//! descriptions and hidden keywords; ↑↓←→ move the selection — three tile columns per
//! row, the list scrolls along (also Home/End) — Enter runs the entry (applies the LSP
//! fix / edits the buffer / opens the modal / quotes into a thread), Esc / backdrop click
//! closes. One overlay at a time: opening closes an open tool modal.

use crate::workspace::*;

/// Tile columns per grid row (keyboard ↑↓ steps this far, rows are built in chunks of
/// this size — render and scroll math share the constant).
const COLUMNS: usize = 3;

/// One LSP code action: the row title and the raw `CodeAction` payload.
type LspItem = (SharedString, serde_json::Value);

/// One tile of the gallery: an LSP code action (applies its edit), an in-place editor
/// action (applies to the selection / whole file), a copy-only tool (opens its
/// [`ToolModal`]) or an "Ask Agent" row (quotes the selection into a thread).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LauncherEntry {
    /// An LSP quickfix/refactor; `slot` indexes the launcher's LSP items (tiles rebuild
    /// whenever the items merge in, so the slot is always valid while displayed).
    Lsp {
        slot: usize,
    },
    /// An in-place action (never wraps the popup-only variants — those are gone with the
    /// popup; the launcher has its own Ask entries).
    Action(LocalAction),
    Tool(ToolKind),
    Ask(AgentAsk),
}

/// Group-table shorthands (const fns so `LAUNCHER_GROUPS` stays a constant).
const fn action(action: LocalAction) -> LauncherEntry {
    LauncherEntry::Action(action)
}
const fn tool(kind: ToolKind) -> LauncherEntry {
    LauncherEntry::Tool(kind)
}
const fn ask(ask: AgentAsk) -> LauncherEntry {
    LauncherEntry::Ask(ask)
}

/// Editor context captured when the launcher opens; decides which groups apply (same
/// signals the old ⌘. popup used for its rows).
#[derive(Clone, Copy, Default)]
pub(crate) struct EditorContext {
    pub(crate) has_editor: bool,
    pub(crate) has_selection: bool,
    pub(crate) can_edit: bool,
}

/// Static groups in display order (header i18n key, entries). Every entry belongs to
/// exactly one group; the LSP section (dynamic) renders on top of these.
const LAUNCHER_GROUPS: &[(&str, &[LauncherEntry])] = &[
    (
        // Needs a selection (the whole point is transforming it in place).
        "tools.section_transform",
        &[
            action(LocalAction::UpperCase),
            action(LocalAction::LowerCase),
        ],
    ),
    (
        // Selection or whole file, needs a writable editor.
        "tools.section_lines",
        &[
            action(LocalAction::SortAsc),
            action(LocalAction::SortDesc),
            action(LocalAction::DedupeLines),
            action(LocalAction::ReverseLines),
            action(LocalAction::TrimTrailing),
            action(LocalAction::RemoveBlankLines),
            action(LocalAction::NumberLines),
        ],
    ),
    (
        "tools.group_encode",
        &[tool(ToolKind::Base64), tool(ToolKind::Url)],
    ),
    (
        "tools.group_formats",
        &[tool(ToolKind::Json), tool(ToolKind::Convert)],
    ),
    (
        "tools.group_web",
        &[tool(ToolKind::Jwt), tool(ToolKind::Regex)],
    ),
    ("tools.group_converters", &[tool(ToolKind::Converters)]),
    (
        "tools.group_generate",
        &[
            tool(ToolKind::Uuid),
            tool(ToolKind::Timestamp),
            tool(ToolKind::Cron),
        ],
    ),
    (
        // Quoting never writes to the buffer, so these survive read-only tabs.
        "tools.section_agent",
        &[
            ask(AgentAsk::Explain),
            ask(AgentAsk::Tests),
            ask(AgentAsk::Refactor),
        ],
    ),
];

/// The badge mark shown on a tile (2–5 characters; symbols already used elsewhere in the
/// UI, so font differences cannot break them).
fn entry_mark(entry: LauncherEntry) -> &'static str {
    match entry {
        LauncherEntry::Lsp { .. } => "FIX",
        LauncherEntry::Action(LocalAction::UpperCase) => "AA",
        LauncherEntry::Action(LocalAction::LowerCase) => "aa",
        LauncherEntry::Action(LocalAction::SortAsc) => "A→Z",
        LauncherEntry::Action(LocalAction::SortDesc) => "Z→A",
        LauncherEntry::Action(LocalAction::DedupeLines) => "DEDUP",
        LauncherEntry::Action(LocalAction::ReverseLines) => "REV",
        LauncherEntry::Action(LocalAction::TrimTrailing) => "TRIM",
        LauncherEntry::Action(LocalAction::RemoveBlankLines) => "BLANK",
        LauncherEntry::Action(LocalAction::NumberLines) => "1…N",
        LauncherEntry::Tool(kind) => match kind {
            ToolKind::Base64 => "B64",
            ToolKind::Url => "%",
            ToolKind::Json => "{}",
            ToolKind::Jwt => "JWT",
            ToolKind::Regex => ".*",
            ToolKind::Timestamp => "EPOCH",
            ToolKind::Uuid => "UUID",
            ToolKind::Convert => "⇄",
            ToolKind::Converters => "HEX",
            ToolKind::Cron => "CRON",
        },
        LauncherEntry::Ask(AgentAsk::Explain) => "WHY",
        LauncherEntry::Ask(AgentAsk::Tests) => "TEST",
        LauncherEntry::Ask(AgentAsk::Refactor) => "REF",
    }
}

/// Resolved row label (title) of a tile.
fn entry_label(entry: LauncherEntry, lsp: &[LspItem]) -> String {
    match entry {
        LauncherEntry::Lsp { slot } => lsp
            .get(slot)
            .map(|(title, _)| title.to_string())
            .unwrap_or_default(),
        LauncherEntry::Action(action) => i18n::t!(action.label_key()),
        LauncherEntry::Tool(kind) => i18n::t!(kind.title_key()),
        LauncherEntry::Ask(ask) => i18n::t!(ask.label_key()),
    }
}

/// Resolved one-line description of a tile (shown in the footer for the selected tile).
fn entry_description(entry: LauncherEntry, lsp: &[LspItem]) -> String {
    match entry {
        // The LSP title is its own best description.
        LauncherEntry::Lsp { .. } => entry_label(entry, lsp),
        LauncherEntry::Action(action) => i18n::t!(match action {
            LocalAction::UpperCase => "tools.action_desc_uppercase",
            LocalAction::LowerCase => "tools.action_desc_lowercase",
            LocalAction::SortAsc => "tools.action_desc_sort_asc",
            LocalAction::SortDesc => "tools.action_desc_sort_desc",
            LocalAction::DedupeLines => "tools.action_desc_dedupe",
            LocalAction::ReverseLines => "tools.action_desc_reverse",
            LocalAction::TrimTrailing => "tools.action_desc_trim_trailing",
            LocalAction::RemoveBlankLines => "tools.action_desc_remove_blank",
            LocalAction::NumberLines => "tools.action_desc_number",
        }),
        LauncherEntry::Tool(kind) => i18n::t!(match kind {
            ToolKind::Base64 => "tools.desc_base64",
            ToolKind::Url => "tools.desc_url",
            ToolKind::Json => "tools.desc_json",
            ToolKind::Jwt => "tools.desc_jwt",
            ToolKind::Regex => "tools.desc_regex",
            ToolKind::Timestamp => "tools.desc_timestamp",
            ToolKind::Uuid => "tools.desc_uuid",
            ToolKind::Convert => "tools.desc_convert",
            ToolKind::Converters => "tools.desc_converters",
            ToolKind::Cron => "tools.desc_cron",
        }),
        LauncherEntry::Ask(ask) => i18n::t!(match ask {
            AgentAsk::Explain => "tools.ask_desc_explain",
            AgentAsk::Tests => "tools.ask_desc_tests",
            AgentAsk::Refactor => "tools.ask_desc_refactor",
        }),
    }
}

/// Hidden search synonyms (typing matches name + description + these). The actions reuse
/// the old ⌘. popup's keyword lists, the tools keep their own, the Ask rows get small
/// ones; LSP tiles match on their title alone.
fn entry_keywords(entry: LauncherEntry) -> &'static [&'static str] {
    match entry {
        LauncherEntry::Lsp { .. } => &[],
        LauncherEntry::Action(action) => action.keywords(),
        LauncherEntry::Tool(kind) => match kind {
            ToolKind::Base64 => &["b64", "base 64", "encode", "decode"],
            ToolKind::Url => &["uri", "percent", "escape", "encode", "decode"],
            ToolKind::Jwt => &["json web token", "auth", "bearer", "token"],
            ToolKind::Json => &["validate", "pretty", "minify", "lint", "format"],
            ToolKind::Regex => &["regexp", "pattern", "test", "match"],
            ToolKind::Timestamp => &["epoch", "unix", "time", "date", "convert"],
            ToolKind::Uuid => &["guid", "id", "generator", "random"],
            ToolKind::Convert => &["yaml", "toml", "json", "config", "converter", "format"],
            ToolKind::Converters => &[
                "hex",
                "binary",
                "decimal",
                "octal",
                "size",
                "bytes",
                "kib",
                "color",
                "rgb",
                "hsl",
                "hexadecimal",
            ],
            ToolKind::Cron => &["crontab", "schedule", "expression", "next run", "timer"],
        },
        LauncherEntry::Ask(AgentAsk::Explain) => &["what does this do", "why", "describe"],
        LauncherEntry::Ask(AgentAsk::Tests) => &["unit test", "spec", "coverage"],
        LauncherEntry::Ask(AgentAsk::Refactor) => &["clean up", "improve", "rewrite", "simplify"],
    }
}

/// Events: an entry was confirmed (the workspace runs it) or the launcher was dismissed
/// (Esc / backdrop / the global keystroke again).
pub(crate) enum QuickToolsEvent {
    Picked(LauncherEntry),
    Dismissed,
}

pub(crate) struct QuickTools {
    theme: Theme,
    accent: Hsla,
    /// Editor context captured at open time (which in-place groups apply).
    context: EditorContext,
    /// LSP code actions for the caret (empty while pending or without a server).
    lsp_items: Vec<LspItem>,
    /// True while the LSP request is in flight (a muted "Checking…" row shows; Enter
    /// holds off so an instant confirmation cannot fire a local action by accident).
    lsp_pending: bool,
    /// Type-to-filter query (case-insensitive substring over name, description, keywords).
    query: String,
    /// Selected tile as an index into [`Self::visible_entries`] (reset to 0 on query change).
    selected: usize,
    /// Grid scroll (the wheel and scrollbar scroll it).
    scroll: gpui::ScrollHandle,
    /// Auto-hiding scrollbar of the grid.
    scrollbar: ui::ScrollbarState,
    focus: FocusHandle,
}

impl EventEmitter<QuickToolsEvent> for QuickTools {}

/// One child of the scrolled list: a group header, a row of up to [`COLUMNS`] tiles or the
/// "Checking…" placeholder row (while the LSP request is in flight). Tiles own their index
/// into [`QuickTools::visible_entries`].
enum ScrollItem {
    Header(&'static str),
    Tiles(Vec<(usize, LauncherEntry)>),
    Pending,
}

impl QuickTools {
    pub(crate) fn new(
        theme: Theme,
        accent: Hsla,
        context: EditorContext,
        lsp_pending: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            theme,
            accent,
            context,
            lsp_items: Vec::new(),
            lsp_pending,
            query: String::new(),
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            scrollbar: ui::ScrollbarState::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Focus target (the workspace focuses it when opening).
    pub(crate) fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }

    /// Index of the selected tile (test seam for key-dispatch tests).
    #[cfg(test)]
    pub(crate) fn selected_index(&self) -> usize {
        self.selected
    }

    /// Whether the LSP request is still in flight (test seam).
    #[cfg(test)]
    pub(crate) fn lsp_pending(&self) -> bool {
        self.lsp_pending
    }

    /// The current filter query (test seam).
    #[cfg(test)]
    pub(crate) fn query_text(&self) -> &str {
        &self.query
    }

    /// The raw LSP action payload for a tile slot (the workspace applies it after close).
    pub(crate) fn lsp_action(&self, slot: usize) -> Option<serde_json::Value> {
        self.lsp_items.get(slot).map(|(_, action)| action.clone())
    }

    /// Does this entry apply to the editor context captured at open time? LSP actions,
    /// tools and Ask rows always do; in-place actions need a writable editor (TRANSFORM
    /// additionally a selection) — the same rules as the old ⌘. popup rows.
    fn applies(&self, entry: LauncherEntry) -> bool {
        match entry {
            LauncherEntry::Lsp { .. } | LauncherEntry::Tool(_) | LauncherEntry::Ask(_) => true,
            LauncherEntry::Action(action) => {
                self.context.has_editor
                    && self.context.can_edit
                    && match action {
                        LocalAction::UpperCase | LocalAction::LowerCase => {
                            self.context.has_selection
                        }
                        _ => true,
                    }
            }
        }
    }

    /// Every applicable entry, in display order (LSP section on top, then the groups).
    fn all_entries(&self) -> Vec<LauncherEntry> {
        let mut entries: Vec<LauncherEntry> = (0..self.lsp_items.len())
            .map(|slot| LauncherEntry::Lsp { slot })
            .collect();
        entries.extend(
            LAUNCHER_GROUPS
                .iter()
                .flat_map(|(_, group)| group.iter().copied())
                .filter(|entry| self.applies(*entry)),
        );
        entries
    }

    /// Entries surviving the current query (display order). An empty query shows everything.
    pub(crate) fn visible_entries(&self) -> Vec<LauncherEntry> {
        let query = self.query.to_lowercase();
        if query.is_empty() {
            return self.all_entries();
        }
        self.all_entries()
            .into_iter()
            .filter(|entry| {
                entry_label(*entry, &self.lsp_items)
                    .to_lowercase()
                    .contains(&query)
                    || entry_description(*entry, &self.lsp_items)
                        .to_lowercase()
                        .contains(&query)
                    || entry_keywords(*entry)
                        .iter()
                        .any(|keyword| keyword.contains(&query))
            })
            .collect()
    }

    /// Append a typed character to the filter and land on the first match.
    pub(crate) fn push_query_char(&mut self, text: &str, cx: &mut Context<Self>) {
        self.query.push_str(text);
        self.selected = 0;
        self.follow_selection();
        cx.notify();
    }

    /// Merge the LSP response into the open launcher (also called with an empty list when
    /// the request failed, clearing the "Checking…" row). LSP tiles land on top; without
    /// user interaction the selection jumps to the first LSP tile, otherwise it stays.
    pub(crate) fn receive_lsp_items(&mut self, items: Vec<LspItem>, cx: &mut Context<Self>) {
        let interacted = !self.query.is_empty() || self.selected != 0;
        self.lsp_items = items;
        self.lsp_pending = false;
        if !self.lsp_items.is_empty() && !interacted {
            self.selected = 0;
        }
        self.follow_selection();
        cx.notify();
    }

    /// The scrolled list's children for the current query: the LSP section (tiles while
    /// pending, a muted "Checking…" row until the response lands), then per group the
    /// header followed by the group's visible entries split into [`COLUMNS`]-column rows.
    /// Render and keyboard scrolling both derive from this, so their indices always agree.
    fn scroll_items(&self) -> Vec<ScrollItem> {
        let visible = self.visible_entries();
        let mut items = Vec::new();
        if self.lsp_pending {
            items.push(ScrollItem::Header("tools.section_lsp"));
            items.push(ScrollItem::Pending);
        } else if !self.lsp_items.is_empty() {
            let group: Vec<(usize, LauncherEntry)> = (0..self.lsp_items.len())
                .filter_map(|slot| {
                    visible
                        .iter()
                        .position(|entry| *entry == LauncherEntry::Lsp { slot })
                        .map(|index| (index, LauncherEntry::Lsp { slot }))
                })
                .collect();
            if !group.is_empty() {
                items.push(ScrollItem::Header("tools.section_lsp"));
                for chunk in group.chunks(COLUMNS) {
                    items.push(ScrollItem::Tiles(chunk.to_vec()));
                }
            }
        }
        for (header_key, entries) in LAUNCHER_GROUPS {
            let group: Vec<(usize, LauncherEntry)> = entries
                .iter()
                .filter_map(|entry| {
                    visible
                        .iter()
                        .position(|visible| visible == entry)
                        .map(|index| (index, *entry))
                })
                .collect();
            if group.is_empty() {
                continue;
            }
            items.push(ScrollItem::Header(header_key));
            for chunk in group.chunks(COLUMNS) {
                items.push(ScrollItem::Tiles(chunk.to_vec()));
            }
        }
        items
    }

    /// Flat child index of the row containing visible entry `entry_index` (the scroll
    /// target that keeps it in view). `None` when the entry is filtered out.
    fn scroll_index_for_entry(&self, entry_index: usize) -> Option<usize> {
        self.scroll_items().iter().position(|item| {
            matches!(item, ScrollItem::Tiles(tiles) if tiles.iter().any(|(index, _)| *index == entry_index))
        })
    }

    /// Scroll the list so the selected tile's row is visible (keyboard navigation follows).
    fn follow_selection(&mut self) {
        if let Some(index) = self.scroll_index_for_entry(self.selected) {
            self.scroll.scroll_to_item(index);
        }
    }

    /// Move the selection by `delta` tiles (wrapping). ←→ step single tiles, ↑↓ by row
    /// ([`COLUMNS`]), and the list scrolls the new row into view.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let length = self.visible_entries().len();
        if length == 0 {
            return;
        }
        self.selected = ((self.selected as isize + delta).rem_euclid(length as isize)) as usize;
        self.follow_selection();
        cx.notify();
    }

    /// Confirm the selected tile: emit `Picked`; the workspace closes the launcher and
    /// runs the entry. While the LSP request is still in flight (and nothing merged yet)
    /// confirmation holds off — an instant Enter must not fire a local action by accident.
    /// Returns what was picked (test seam; `None` = no tiles / still checking).
    pub(crate) fn confirm(&mut self, cx: &mut Context<Self>) -> Option<LauncherEntry> {
        if self.lsp_pending && self.lsp_items.is_empty() {
            return None;
        }
        let picked = self.visible_entries().get(self.selected).copied();
        if let Some(entry) = picked {
            cx.emit(QuickToolsEvent::Picked(entry));
        }
        picked
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(QuickToolsEvent::Dismissed),
            "enter" => {
                self.confirm(cx);
            }
            "left" => self.step(-1, cx),
            "right" => self.step(1, cx),
            "up" => self.step(-(COLUMNS as isize), cx),
            "down" => self.step(COLUMNS as isize, cx),
            // Home/End jump to the first / last tile (the list follows).
            "home" => {
                let length = self.visible_entries().len();
                if length > 0 {
                    self.selected = 0;
                    self.follow_selection();
                    cx.notify();
                }
            }
            "end" => {
                let length = self.visible_entries().len();
                if length > 0 {
                    self.selected = length - 1;
                    self.follow_selection();
                    cx.notify();
                }
            }
            // Backspace edits the filter; with an empty query it closes.
            "backspace" => match self.query.pop() {
                Some(_) => {
                    self.selected = 0;
                    self.follow_selection();
                    cx.notify();
                }
                None => cx.emit(QuickToolsEvent::Dismissed),
            },
            _ => {
                // Typing filters; combos with modifiers are not text — they close,
                // preserving the old any-other-key behavior.
                let modifiers = event.keystroke.modifiers;
                let text = event.keystroke.key_char.as_deref();
                let typed = !(modifiers.platform
                    || modifiers.control
                    || modifiers.alt
                    || modifiers.function)
                    && text.is_some_and(|text| {
                        !text.is_empty() && !text.chars().any(char::is_control)
                    });
                if let Some(text) = text.filter(|_| typed) {
                    self.push_query_char(text, cx);
                } else {
                    cx.emit(QuickToolsEvent::Dismissed);
                }
            }
        }
    }
}

impl Render for QuickTools {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent;

        // Card width `min(720, viewport − 64)`; top-anchored like the tool modal, three
        // compact single-line tile columns.
        let viewport = window.viewport_size();
        let card_width = (viewport.width - px(64.)).clamp(px(420.), px(720.));
        let top = (viewport.height * 0.12).max(px(24.));
        let max_height = (viewport.height - top - px(64.)).clamp(px(240.), px(560.));

        // Header: accent dot + title + × (same shell as the tool modal).
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_none().size(px(7.)).rounded_full().bg(accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("tools.section_tools"))),
            )
            .child(
                div()
                    .id("tools-launcher-close")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(6.))
                    .text_size(px(14.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("×")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _window, cx| {
                            cx.emit(QuickToolsEvent::Dismissed);
                        }),
                    ),
            );

        // Filter row: query text with an accent caret.
        let filter_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(theme.bg3)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child("›"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(if self.query.is_empty() {
                        theme.fg2
                    } else {
                        theme.fg0
                    })
                    .child(if self.query.is_empty() {
                        SharedString::from(i18n::t!("code_actions.filter_placeholder"))
                    } else {
                        SharedString::from(self.query.clone())
                    }),
            )
            .child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent));

        // Grid: the LSP section (tiles or the "Checking…" row), then one section per
        // applicable group, exactly [`COLUMNS`] single-line tiles per row. The selected
        // tile lights with an accent border and tint; every tile is a small raised card
        // (border + shadow); clicking selects and runs it.
        let mut sections: Vec<gpui::AnyElement> = Vec::new();
        for item in self.scroll_items() {
            match item {
                ScrollItem::Header(header_key) => sections.push(
                    div()
                        .px(px(2.))
                        .pt(px(6.))
                        .pb(px(1.))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(header_key)))
                        .into_any_element(),
                ),
                ScrollItem::Pending => sections.push(
                    div()
                        .px(px(6.))
                        .py(px(4.))
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("code_actions.checking")))
                        .into_any_element(),
                ),
                ScrollItem::Tiles(row) => {
                    let tiles = row.iter().map(|&(index, entry)| {
                        let is_selected = self.selected == index;
                        div()
                            .id(("tool-tile", index))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(6.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(if is_selected { accent } else { theme.border })
                            .bg(if is_selected {
                                accent.alpha(0.16)
                            } else {
                                theme.bg2
                            })
                            .shadow(vec![gpui::BoxShadow::new(
                                px(0.),
                                px(1.),
                                gpui::hsla(0., 0., 0., 0.3),
                            )
                            .blur_radius(px(2.))])
                            .hover(|style| style.bg(theme.bg3))
                            // Badge: accent-marked square with the entry's mark.
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(30.))
                                    .h(px(18.))
                                    .rounded(px(4.))
                                    .text_size(px(8.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(accent)
                                    .child(entry_mark(entry)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.5))
                                    .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                                    .child(SharedString::from(entry_label(entry, &self.lsp_items))),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    this.selected = index;
                                    this.confirm(cx);
                                }),
                            )
                            .into_any_element()
                    });
                    sections.push(div().flex().gap(px(5.)).children(tiles).into_any_element());
                }
            }
        }

        // Footer: the selected tile's description (what it does) on the left, the match
        // count on the right; the interaction hints fill the left when nothing matches.
        let visible = self.visible_entries();
        let visible_count = visible.len();
        let left = if visible_count == 0 {
            i18n::t!("code_actions.no_matches")
        } else {
            visible
                .get(self.selected)
                .map(|entry| entry_description(*entry, &self.lsp_items))
                .filter(|description| !description.is_empty())
                .unwrap_or_else(|| {
                    i18n::t!(
                        "tools.launcher_footer",
                        "count" => visible_count.to_string()
                    )
                })
        };
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(2.))
            .pt(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(10.5))
            .text_color(theme.fg2)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(SharedString::from(left)),
            )
            .child(
                div()
                    .flex_none()
                    .child(SharedString::from(format!("{visible_count}"))),
            );

        let list = div()
            .flex()
            .flex_col()
            .id("tools-launcher-list")
            .max_h(max_height)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()))
            .when(sections.is_empty(), |element| {
                element.child(
                    div()
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("code_actions.no_matches"))),
                )
            })
            .children(sections);

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(top)
            .bg(gpui::hsla(0., 0., 0., 0.35))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.emit(QuickToolsEvent::Dismissed)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w(card_width)
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(10.))
                    .p(px(12.))
                    .shadow(vec![gpui::BoxShadow::new(
                        px(0.),
                        px(6.),
                        gpui::hsla(0., 0., 0., 0.4),
                    )
                    .blur_radius(px(16.))])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(filter_row)
                    .child(div().relative().child(list).child(ui::scrollbar(
                        "tools-launcher-scrollbar",
                        ui::ScrollTarget::Div(self.scroll.clone()),
                        &self.scrollbar,
                        &theme,
                        window,
                    )))
                    .child(footer),
            )
    }
}

impl Workspace {
    /// The `workspace::ToolsLauncher` action (⌘' / ⌘.; global, any focus).
    pub(crate) fn open_tools_launcher_action(
        &mut self,
        _: &ToolsLauncher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tools_launcher(window, cx);
    }

    /// Open the centered quick-tools gallery — the one code-actions surface (⌘' / ⌘. /
    /// statusbar wrench / palette). Toggle: while open, the same call closes it. An open
    /// tool modal closes first. For a supported file an LSP code-action request is issued
    /// for the caret line; the response merges into the open launcher.
    pub(crate) fn open_tools_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.tools_launcher.is_some() {
            self.close_tools_launcher(window, cx);
            return;
        }
        if self.overlays.tool_modal.is_some() {
            self.close_tool_modal(window, cx);
        }
        let theme = self.theme.clone();
        let accent = self.accent();
        // Which in-place groups apply right now + the LSP request for the caret (same
        // payload the old popup sent: the diagnostics on the caret line as context).
        let (context, lsp_request) = match self.active_editor() {
            Some(editor) => {
                let view = editor.read(cx);
                let buffer = view.buffer();
                let context = EditorContext {
                    has_editor: true,
                    has_selection: buffer
                        .selections()
                        .iter()
                        .any(|selection| !selection.is_empty()),
                    can_edit: !buffer.is_read_only(),
                };
                let lsp_info = buffer
                    .path()
                    .filter(|path| language_server_for(path).is_some())
                    .filter(|_| self.active_session().editor_area.lsp_initialized)
                    .map(|path| {
                        let (line, character) = view.cursor_lsp_position();
                        (path.to_path_buf(), line, character)
                    });
                let lsp_request = match (lsp_info, self.active_session().editor_area.lsp.as_ref()) {
                    (Some((path, line, character)), Some(lsp)) => {
                        let diagnostics = self
                            .active_session()
                            .editor_area
                            .raw_diagnostics
                            .get(&path)
                            .and_then(|value| value.as_array())
                            .map(|array| {
                                array
                                    .iter()
                                    .filter(|diagnostic| {
                                        diagnostic
                                            .pointer("/range/start/line")
                                            .and_then(|v| v.as_u64())
                                            .map(|l| l as u32 == line)
                                            .unwrap_or(false)
                                    })
                                    .cloned()
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        Some(lsp.code_actions(
                            &path,
                            line,
                            character,
                            serde_json::Value::Array(diagnostics),
                        ))
                    }
                    _ => None,
                };
                (context, lsp_request)
            }
            None => (EditorContext::default(), None),
        };
        let launcher =
            cx.new(|cx| QuickTools::new(theme, accent, context, lsp_request.is_some(), cx));
        cx.subscribe_in(
            &launcher,
            window,
            |this, launcher, event, window, cx| match event {
                QuickToolsEvent::Picked(entry) => {
                    // Take the LSP payload before closing (the launcher is dropped with
                    // the overlay; focus returns to the editor while the entry runs).
                    let lsp_action = match entry {
                        LauncherEntry::Lsp { slot } => launcher.read(cx).lsp_action(*slot),
                        _ => None,
                    };
                    this.close_tools_launcher(window, cx);
                    match entry {
                        LauncherEntry::Lsp { .. } => {
                            if let Some(action) = lsp_action {
                                this.apply_lsp_code_action(action, window, cx);
                            }
                        }
                        LauncherEntry::Action(action) => {
                            this.apply_local_action(*action, window, cx)
                        }
                        LauncherEntry::Tool(kind) => this.open_tool_modal(*kind, window, cx),
                        LauncherEntry::Ask(ask) => this.ask_agent_about_selection(*ask, window, cx),
                    }
                }
                QuickToolsEvent::Dismissed => this.close_tools_launcher(window, cx),
            },
        )
        .detach();
        // The LSP response merges into this launcher (a closed one simply takes a late
        // response without showing it).
        if let Some(receiver) = lsp_request {
            let launcher = launcher.clone();
            cx.spawn(async move |_workspace, cx| {
                let response = receiver.await;
                if std::env::var_os("MYCODER_LSP_DEBUG").is_some() {
                    eprintln!("code_actions response: {response:?}");
                }
                let items: Vec<LspItem> = match response {
                    Ok(Ok(value)) => value
                        .as_array()
                        .map(|array| {
                            array
                                .iter()
                                .filter_map(|action| {
                                    let title = action.get("title")?.as_str()?.to_string();
                                    Some((SharedString::from(title), action.clone()))
                                })
                                .take(20)
                                .collect()
                        })
                        .unwrap_or_default(),
                    // A failed request still clears the "Checking…" row.
                    _ => Vec::new(),
                };
                launcher.update(cx, |launcher, cx| {
                    launcher.receive_lsp_items(items, cx);
                });
            })
            .detach();
        }
        let handle = launcher.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.overlays.tools_launcher = Some(launcher);
        cx.notify();
    }

    pub(crate) fn close_tools_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.tools_launcher.take().is_none() {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// The launcher overlay (centered dim card; see [`QuickTools`]).
    pub(crate) fn render_tools_launcher(
        &self,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let launcher = self.overlays.tools_launcher.clone()?;
        Some(launcher.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Full editor context: every static group applies (22 entries).
    fn full_context() -> EditorContext {
        EditorContext {
            has_editor: true,
            has_selection: true,
            can_edit: true,
        }
    }

    fn launcher_with(cx: &mut gpui::TestAppContext, context: EditorContext) -> Entity<QuickTools> {
        cx.new(|cx| QuickTools::new(Theme::dark(), gpui::red(), context, false, cx))
    }

    fn launcher(cx: &mut gpui::TestAppContext) -> Entity<QuickTools> {
        launcher_with(cx, full_context())
    }

    #[test]
    fn inventory_twenty_two_entries_across_eight_groups() {
        assert_eq!(LAUNCHER_GROUPS.len(), 8, "eight groups");
        let flat: Vec<LauncherEntry> = LAUNCHER_GROUPS
            .iter()
            .flat_map(|(_, group)| group.iter().copied())
            .collect();
        assert_eq!(flat.len(), 22, "9 in-place actions + 10 tools + 3 asks");
        // Every group's entries appear exactly once (no dupes, no strays).
        for entry in &flat {
            assert_eq!(
                LAUNCHER_GROUPS
                    .iter()
                    .filter(|(_, group)| group.contains(entry))
                    .count(),
                1,
                "{entry:?} is in exactly one group"
            );
        }
    }

    #[gpui::test]
    fn filter_matches_names_descriptions_and_keywords(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, _cx| {
            // Tool row name (title).
            launcher.query = "jwt".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Tool(ToolKind::Jwt)]
            );
            // Hidden tool keyword synonym.
            launcher.query = "b64".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Tool(ToolKind::Base64)]
            );
            // Tool description text.
            launcher.query = "time-ordered".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Tool(ToolKind::Uuid)]
            );
            // In-place action label.
            launcher.query = "uppercase".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Action(LocalAction::UpperCase)]
            );
            // Ask row label.
            launcher.query = "tests".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Ask(AgentAsk::Tests)]
            );
            // A query that matches nothing.
            launcher.query = "zzz".into();
            assert!(launcher.visible_entries().is_empty());
            // The empty query shows all applicable entries again.
            launcher.query.clear();
            assert_eq!(launcher.visible_entries().len(), 22);
        });
    }

    #[gpui::test]
    fn lsp_tiles_merge_on_top_and_match_by_title(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, cx| {
            // Pending: a "Checking…" placeholder is part of the scroll model and Enter
            // holds off (an instant confirmation must not fire a local action).
            launcher.lsp_pending = true;
            let items = launcher.scroll_items();
            assert!(matches!(items[0], ScrollItem::Header("tools.section_lsp")));
            assert!(matches!(items[1], ScrollItem::Pending));
            assert_eq!(launcher.confirm(cx), None, "Enter holds off while pending");

            // The response lands: LSP tiles sit on top, selected lands on the first one,
            // and the payload round-trips.
            launcher.receive_lsp_items(
                vec![
                    (
                        SharedString::from("Quick fix: import foo"),
                        serde_json::json!({"title": "Quick fix: import foo"}),
                    ),
                    (
                        SharedString::from("Refactor: extract variable"),
                        serde_json::json!({"title": "Refactor: extract variable"}),
                    ),
                ],
                cx,
            );
            let entries = launcher.visible_entries();
            assert_eq!(entries.len(), 24, "22 static + 2 LSP");
            assert_eq!(
                entries[0],
                LauncherEntry::Lsp { slot: 0 },
                "LSP tiles render on top"
            );
            assert_eq!(
                launcher.lsp_action(1).and_then(|action| action
                    .get("title")
                    .and_then(|title| title.as_str())
                    .map(str::to_string)),
                Some("Refactor: extract variable".to_string())
            );
            // LSP tiles filter by title.
            launcher.query = "extract".into();
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Lsp { slot: 1 }]
            );
            launcher.query.clear();
            // The scroll model carries an LSP row of tiles under its own header.
            let items = launcher.scroll_items();
            assert!(matches!(items[0], ScrollItem::Header("tools.section_lsp")));
            assert!(matches!(&items[1], ScrollItem::Tiles(tiles) if tiles.len() == 2));
        });
    }

    #[gpui::test]
    fn typing_lands_on_the_first_match_and_confirm_emits_pick(cx: &mut gpui::TestAppContext) {
        let gallery = launcher(cx);
        gallery.update(cx, |launcher, cx| {
            launcher.selected = 7;
            for character in "cron".chars() {
                launcher.push_query_char(&character.to_string(), cx);
            }
            assert_eq!(launcher.query, "cron");
            assert_eq!(
                launcher.visible_entries(),
                vec![LauncherEntry::Tool(ToolKind::Cron)]
            );
            assert_eq!(launcher.selected, 0, "typing resets to the first match");
            assert_eq!(
                launcher.confirm(cx),
                Some(LauncherEntry::Tool(ToolKind::Cron))
            );
        });
        // An in-place action confirms into its LocalAction (the workspace applies it to
        // the selection / whole file, exactly like the old ⌘. row).
        let picker = launcher(cx);
        picker.update(cx, |launcher, cx| {
            for character in "uppercase".chars() {
                launcher.push_query_char(&character.to_string(), cx);
            }
            assert_eq!(
                launcher.confirm(cx),
                Some(LauncherEntry::Action(LocalAction::UpperCase))
            );
        });
    }

    #[gpui::test]
    fn stepping_wraps_through_the_tiles(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, cx| {
            let total = launcher.visible_entries().len();
            assert_eq!(total, 22);
            launcher.step(3, cx);
            assert_eq!(launcher.selected, 3, "↑↓ step one row (three columns)");
            launcher.step(-3, cx);
            assert_eq!(launcher.selected, 0);
            launcher.step(-3, cx);
            assert_eq!(launcher.selected, total - 3, "wraps backwards");
            launcher.step(1, cx);
            assert_eq!(launcher.selected, total - 2);
            launcher.step(1, cx);
            assert_eq!(launcher.selected, total - 1);
            launcher.step(1, cx);
            assert_eq!(launcher.selected, 0, "wraps forwards");
            // An empty result set never moves the selection.
            launcher.query = "zzz".into();
            launcher.selected = 0;
            launcher.step(3, cx);
            assert_eq!(launcher.selected, 0);
        });
    }

    #[gpui::test]
    fn scroll_items_are_headers_and_three_tile_rows(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, _cx| {
            let items = launcher.scroll_items();
            // Eight headers; groups hold 2/7/2/2/2/1/3/3 tiles → rows 1+3+1+1+1+1+1+1 = 10.
            assert_eq!(
                items
                    .iter()
                    .filter(|item| matches!(item, ScrollItem::Header(_)))
                    .count(),
                8
            );
            assert_eq!(items.len(), 8 + 10);
            // No row holds more tiles than there are columns.
            assert!(items.iter().all(|item| match item {
                ScrollItem::Tiles(tiles) => tiles.len() <= COLUMNS,
                ScrollItem::Header(_) | ScrollItem::Pending => true,
            }));
            // Every visible entry appears in exactly one row.
            let mut seen: Vec<usize> = items
                .iter()
                .filter_map(|item| match item {
                    ScrollItem::Tiles(tiles) => Some(tiles.iter().map(|(index, _)| *index)),
                    ScrollItem::Header(_) | ScrollItem::Pending => None,
                })
                .flatten()
                .collect();
            seen.sort_unstable();
            assert_eq!(seen, (0..22).collect::<Vec<_>>());
        });
    }

    #[gpui::test]
    fn scroll_index_maps_tiles_to_their_rows(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, _cx| {
            // Entry 0 lives in the first tile row (right after the first header).
            assert_eq!(launcher.scroll_index_for_entry(0), Some(1));
            // The last entry (Ask Refactor, 3-tile group) has a row too.
            assert!(launcher.scroll_index_for_entry(21).is_some());
            // Filtered-out tiles have no row.
            assert_eq!(launcher.scroll_index_for_entry(99), None);
            // Filtering renumbers: "cron" leaves one header + one row.
            launcher.query = "cron".into();
            assert_eq!(launcher.scroll_items().len(), 2);
            assert_eq!(launcher.scroll_index_for_entry(0), Some(1));
        });
    }

    #[gpui::test]
    fn selection_follows_to_the_filtered_first_row(cx: &mut gpui::TestAppContext) {
        let launcher = launcher(cx);
        launcher.update(cx, |launcher, cx| {
            // Select a deep tile, then filter: the selection resets to tile 0 and the
            // scroll target is its row (call must not panic and must land on row 1).
            launcher.selected = 21;
            for character in "cron".chars() {
                launcher.push_query_char(&character.to_string(), cx);
            }
            assert_eq!(launcher.selected, 0);
            assert_eq!(launcher.scroll_index_for_entry(launcher.selected), Some(1));
        });
    }

    #[gpui::test]
    fn editor_context_gates_the_inplace_groups(cx: &mut gpui::TestAppContext) {
        // No editor: copy-only tools and Ask survive; every in-place action drops.
        let launcher = launcher_with(cx, EditorContext::default());
        launcher.update(cx, |launcher, _cx| {
            let entries = launcher.visible_entries();
            assert_eq!(entries.len(), 13, "10 tools + 3 asks");
            assert!(entries
                .iter()
                .all(|entry| !matches!(entry, LauncherEntry::Action(_))));
        });
        // Read-only tab: same — nothing can be edited in place (tools are copy-only).
        let launcher = launcher_with(
            cx,
            EditorContext {
                has_editor: true,
                has_selection: true,
                can_edit: false,
            },
        );
        launcher.update(cx, |launcher, _cx| {
            assert_eq!(launcher.visible_entries().len(), 13);
        });
        // Caret without a selection: the LINES utilities stay, TRANSFORM drops.
        let launcher = launcher_with(
            cx,
            EditorContext {
                has_editor: true,
                has_selection: false,
                can_edit: true,
            },
        );
        launcher.update(cx, |launcher, _cx| {
            let entries = launcher.visible_entries();
            assert_eq!(entries.len(), 20, "no UPPERCASE / lowercase");
            assert!(entries.iter().all(|entry| !matches!(
                entry,
                LauncherEntry::Action(LocalAction::UpperCase)
                    | LauncherEntry::Action(LocalAction::LowerCase)
            )));
            assert!(entries.contains(&LauncherEntry::Action(LocalAction::SortAsc)));
        });
    }
}
