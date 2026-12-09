//! ui — reusable UI components. The core is [`Picker`] (one fuzzy list reused by every modal).
//!
//! ARCHITECTURE §4: the command palette, file finder and project switcher all ride on this Picker.
//! It holds a list of [`PickerItem`]s and reports confirm/cancel via [`PickerEvent`]
//! (the host interprets the ids). Colors are used only in the positions allowed by UI-SPEC §1.3 (selected face = accent-dim).
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

/// Font settings (UI and code, O27). Pull names from here instead of hardcoding them.
mod density;
pub mod emoji;
pub mod fonts;
/// Path and URL detection in body text (shared by `agent_panel` transcripts and `terminal_view`).
pub mod links;
/// Keyboard scrolling and auto-hiding scrollbars (shared by all screens).
pub mod scroll;
pub use density::{row_height, row_padding, RowDensity};
pub use fonts::{code_font, ui_font, FontFamilies};
pub use scroll::{
    on_scroll_actions, scrollbar, scrollbar_horizontal, DelegateTarget, ScrollLineDown,
    ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollTarget, ScrollToBottom, ScrollToTop,
    ScrollbarState, PAGE_OVERLAP,
};

use gpui::{
    div, ease_out_quint, hsla, prelude::*, px, svg, Animation, AnimationExt, AnyView, App,
    BoxShadow, Context, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, KeyDownEvent,
    MouseButton, Render, ScrollHandle, SharedString, Window,
};
use std::path::PathBuf;
use std::time::Duration;
use theme_core::Theme;

/// Payload and ghost when dragging an explorer row. Three possible destinations:
/// the chat composer (@mention reference), a folder/background in the explorer (Finder-style move), and
/// the terminal (paste the quoted path).
/// `path` is the display string for @mentions (preferably project-relative); `source` is the absolute path used for moving.
#[derive(Clone)]
pub struct DraggedFile {
    pub path: SharedString,
    pub source: PathBuf,
    pub theme: Theme,
}

impl Render for DraggedFile {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.bg2)
            .border_1()
            .border_color(self.theme.border)
            .text_size(px(12.))
            .text_color(self.theme.fg0)
            .child(format!("@{}", self.path))
    }
}

/// A simple tooltip that fades in on hover. gpui creates the tooltip view after a 500ms delay, but
/// **does not animate it**, so we apply a one-shot opacity 0→1 fade-in here on appearance
/// (one-shot, so no redraw after settling = does not break idle 0%).
/// Usage: `div().id("x").tooltip(ui::Tooltip::text("Description", theme))`.
pub struct Tooltip {
    text: SharedString,
    theme: Theme,
}

impl Tooltip {
    /// Returns a builder (`Fn(&mut Window, &mut App) -> AnyView`) that can be passed straight to `.tooltip(...)`.
    pub fn text(
        text: impl Into<SharedString>,
        theme: Theme,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let text = text.into();
        move |_window, cx| {
            let tooltip = Tooltip {
                text: text.clone(),
                theme: theme.clone(),
            };
            cx.new(|_cx| tooltip).into()
        }
    }

    /// Dev preview: returns the tooltip contents (a static box with no fade). Check its look in headless capture.
    pub fn preview(text: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
        tooltip_box(text.into(), theme)
    }
}

/// Tooltip appearance (rounded corners, bg2, border, drop shadow, text). Shared by render and preview.
fn tooltip_box(text: SharedString, theme: &Theme) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(theme.bg2)
        .border_1()
        .border_color(theme.border)
        .text_size(px(11.5))
        .text_color(theme.fg0)
        // Shadow for a floating feel (slightly darker for the dark UI).
        .shadow(vec![
            BoxShadow::new(px(0.), px(4.), hsla(0., 0., 0., 0.36)).blur_radius(px(12.))
        ])
        .child(text)
}

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // Add padding for the shadow so it looks like it floats. One-shot fade-in on appearance (gpui does not
        // animate tooltips, so we add the fade-in here; one-shot = no redraw after settling).
        div()
            .p(px(4.))
            .child(tooltip_box(self.text.clone(), &self.theme))
            .with_animation(
                "tooltip-fade",
                Animation::new(Duration::from_millis(110)).with_easing(ease_out_quint()),
                |element, delta| element.opacity(delta),
            )
    }
}

/// One Picker item. `id` is interpreted by the host (file index, project index, etc.).
pub struct PickerItem {
    pub id: usize,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    /// Leading ● (project color, M12-12). Hidden when None.
    pub accent: Option<Hsla>,
    /// Small dot cluster at the right (running thread colors; M12-12's "what is running where").
    pub dots: Vec<Hsla>,
    /// Ranking boost (added to the fuzzy-match score; default 0). Used by ⌘P for "recently opened files first"
    /// and "ignored files last" (D19). It cannot force non-matching items to appear.
    pub boost: i32,
    /// If the name does not match, also search `detail` (path, etc.). Such matches rank below name matches
    /// (for finding recently used items by a name in the middle of a folder path; default false).
    pub match_detail: bool,
}

impl PickerItem {
    pub fn new(id: usize, label: impl Into<SharedString>) -> Self {
        Self {
            id,
            label: label.into(),
            detail: None,
            accent: None,
            dots: Vec::new(),
            boost: 0,
            match_detail: false,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn with_accent(mut self, color: Hsla) -> Self {
        self.accent = Some(color);
        self
    }

    pub fn with_dots(mut self, dots: Vec<Hsla>) -> Self {
        self.dots = dots;
        self
    }

    pub fn with_boost(mut self, boost: i32) -> Self {
        self.boost = boost;
        self
    }

    /// If the name does not match, also search `detail` ([`Self::match_detail`]).
    pub fn with_match_detail(mut self) -> Self {
        self.match_detail = true;
        self
    }
}

/// Notifications from the Picker to the host. The id is [`PickerItem::id`] (interpreted by the host).
pub enum PickerEvent {
    /// The selection was highlighted (moved by arrow keys/typing). Used for theme selector live previews, etc.
    Highlighted(usize),
    Confirmed(usize),
    /// ⌘⏎ confirmation (VSCode Open Recent compatibility = secondary semantics such as "open in a new window").
    /// Hosts that do not support this mode may treat it the same as a normal Confirmed.
    ConfirmedSecondary(usize),
    Dismissed,
}

/// Modal with a fuzzy list.
pub struct Picker {
    query_action: Option<(usize, SharedString)>,
    /// Row shown only when nothing matches the input (⌘P's "Search ignored files too", D19).
    /// Hidden if there is at least one match (keeps the normal list clean).
    fallback_action: Option<(usize, SharedString)>,
    placeholder: SharedString,
    query: String,
    items: Vec<PickerItem>,
    filtered: Vec<usize>,
    selected: usize,
    focus_handle: FocusHandle,
    theme: Theme,
    accent: Hsla,
    /// Single-line input placed in the input row (a proper IME-aware field built by the host). If None, the Picker
    /// receives keys and draws the text itself (tests, hosts that do not pass a field). The host copies the field's contents via [`Self::set_query`].
    input: Option<AnyView>,
    /// Whether the input is empty (whether to show the placeholder). Uncommitted IME text still counts as non-empty.
    input_empty: bool,
    /// List scroll state (keeps the row selected with ↑↓ in view).
    scroll_handle: ScrollHandle,
    /// Auto-hiding scrollbar (follows mouse wheel and page moves).
    scrollbar: ScrollbarState,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    pub fn new(
        placeholder: impl Into<SharedString>,
        items: Vec<PickerItem>,
        theme: Theme,
        accent: Hsla,
        cx: &mut Context<Self>,
    ) -> Self {
        // Even with an empty query, sort by boost (⌘P's recently opened files). Without boosts, keep the original order.
        let filtered = rank_items("", &items);
        Self {
            query_action: None,
            fallback_action: None,
            placeholder: placeholder.into(),
            query: String::new(),
            items,
            filtered,
            selected: 0,
            focus_handle: cx.focus_handle(),
            theme,
            accent,
            input: None,
            input_empty: true,
            scroll_handle: ScrollHandle::new(),
            scrollbar: ScrollbarState::new(),
        }
    }

    /// Places a single-line input in the input row ([`Self::input`]). Keys (↑↓, ⏎, esc) are received by the host
    /// before the input's bindings and routed to [`Self::select_previous`] etc.
    pub fn set_input(&mut self, input: AnyView, cx: &mut Context<Self>) {
        self.input = Some(input);
        cx.notify();
    }

    /// Copies from the host whether the input is empty (to show the placeholder).
    pub fn set_input_empty(&mut self, empty: bool, cx: &mut Context<Self>) {
        if self.input_empty != empty {
            self.input_empty = empty;
            cx.notify();
        }
    }

    /// Moves the selection one item up (↑).
    pub fn select_previous(&mut self, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    /// Moves the selection one item down (↓).
    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    /// Moves the selection one page up (PageUp). Stops at the edge (unlike the wrapping ↑↓).
    pub fn select_page_up(&mut self, cx: &mut Context<Self>) {
        self.select_page(-1, cx);
    }

    /// Moves the selection one page down (PageDown).
    pub fn select_page_down(&mut self, cx: &mut Context<Self>) {
        self.select_page(1, cx);
    }

    /// Goes to the first candidate (Home).
    pub fn select_first(&mut self, cx: &mut Context<Self>) {
        if self.filtered.is_empty() || self.selected == 0 {
            return;
        }
        self.selected = 0;
        self.scroll_handle.scroll_to_item(0);
        self.emit_highlight(cx);
        cx.notify();
    }

    /// Goes to the last candidate (End).
    pub fn select_last(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.filtered.len().checked_sub(1) else {
            return;
        };
        if self.selected == last {
            return;
        }
        self.selected = last;
        self.scroll_handle.scroll_to_item(last);
        self.emit_highlight(cx);
        cx.notify();
    }

    fn select_page(&mut self, direction: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        // One page = 10 rows (palette max height 340px, rows around 24px).
        const PAGE: usize = 10;
        let last = self.filtered.len() - 1;
        let current = self.selected.min(last);
        let next = if direction < 0 {
            current.saturating_sub(PAGE)
        } else {
            (current + PAGE).min(last)
        };
        if next == self.selected {
            return;
        }
        self.selected = next;
        self.scroll_handle.scroll_to_item(next);
        self.emit_highlight(cx);
        cx.notify();
    }

    /// ⌘⏎ confirmation ([`PickerEvent::ConfirmedSecondary`]).
    pub fn confirm_selected_secondary(&mut self, cx: &mut Context<Self>) {
        self.confirm_secondary(cx);
    }

    /// Closes (same as esc: [`PickerEvent::Dismissed`]).
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Dismissed);
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Row that creates an item with the typed name. Everything happens in the same Picker as selecting an existing candidate.
    pub fn set_query_action(
        &mut self,
        id: usize,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.query_action = Some((id, label.into()));
        self.refilter();
        cx.notify();
    }

    /// Sets a row shown only when nothing matches (`None` removes it). On confirmation it reports `id`.
    pub fn set_fallback_action(
        &mut self,
        action: Option<(usize, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        self.fallback_action = action;
        cx.notify();
    }

    /// Whether the no-match row is currently shown (there is input and no item matches).
    pub fn fallback_visible(&self) -> bool {
        self.fallback_action.is_some() && !self.query.trim().is_empty() && self.filtered.is_empty()
    }

    /// Appends items (rows collected further in the background, e.g. ⌘P's second pass). Refilters with the current query and
    /// selects the first match.
    pub fn append_items(&mut self, items: Vec<PickerItem>, cx: &mut Context<Self>) {
        self.items.extend(items);
        self.refilter();
        self.emit_highlight(cx);
        cx.notify();
    }

    /// Ids of the currently matching items (in order). For tests and programmatic control.
    pub fn matched_ids(&self) -> Vec<usize> {
        self.filtered
            .iter()
            .filter_map(|&index| self.items.get(index).map(|item| item.id))
            .collect()
    }

    /// Swaps the theme (so the Picker itself follows during a live preview).
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Replaces the items (feeds in rows collected in the background; M12-12 ⌘O dashboard).
    /// Refilters with the current query and reselects the row with the same id as before (even if rows were inserted in between,
    /// the selection does not move). If that id disappeared, clamp the selection into range.
    pub fn set_items(&mut self, items: Vec<PickerItem>, cx: &mut Context<Self>) {
        let selected = self.selected;
        let selected_id = self.selected_id();
        self.items = items;
        self.refilter();
        self.selected = selected_id
            .and_then(|id| {
                self.filtered
                    .iter()
                    .position(|&index| self.items[index].id == id)
            })
            .unwrap_or_else(|| selected.min(self.filtered.len().saturating_sub(1)));
        cx.notify();
    }

    /// Id of the currently selected row (None if there is no match). For hosts that draw something else in sync with the selection
    /// (e.g. highlighting the selected project on the rail in ⌘O).
    pub fn selected_id(&self) -> Option<usize> {
        self.filtered
            .get(self.selected)
            .and_then(|&index| self.items.get(index))
            .map(|item| item.id)
    }

    /// Sets the query directly and refilters (for dev probes / programmatic control).
    pub fn set_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        self.query = query.into();
        self.refilter();
        self.emit_highlight(cx);
        cx.notify();
    }

    /// Confirms the current selection (same as Enter; for dev probes / programmatic control).
    pub fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        self.confirm(cx);
    }

    /// Reports the currently highlighted item's id to the host (for live previews).
    fn emit_highlight(&mut self, cx: &mut Context<Self>) {
        if let Some(&item_index) = self.filtered.get(self.selected) {
            cx.emit(PickerEvent::Highlighted(self.items[item_index].id));
        }
    }

    fn refilter(&mut self) {
        if let Some((id, _)) = &self.query_action {
            self.items.retain(|item| item.id != *id);
        }
        self.filtered = rank_items(&self.query, &self.items);
        if let Some((id, label)) = &self.query_action {
            if !self.query.trim().is_empty() {
                self.filtered.push(self.items.len());
                self.items.push(PickerItem::new(
                    *id,
                    format!("{label}: {}", self.query.trim()),
                ));
            }
        }
        self.selected = 0;
        self.scroll_handle.scroll_to_item(0);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        let len = self.filtered.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll_handle.scroll_to_item(self.selected);
        self.emit_highlight(cx);
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(&item_index) = self.filtered.get(self.selected) {
            cx.emit(PickerEvent::Confirmed(self.items[item_index].id));
        } else if self.fallback_visible() {
            if let Some((id, _)) = &self.fallback_action {
                cx.emit(PickerEvent::Confirmed(*id));
            }
        }
    }

    fn confirm_secondary(&mut self, cx: &mut Context<Self>) {
        if let Some(&item_index) = self.filtered.get(self.selected) {
            cx.emit(PickerEvent::ConfirmedSecondary(self.items[item_index].id));
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // If there is an input field, character and editing keys belong to it (picking them up here would duplicate input). The host receives ↑↓⏎esc
        // before the input's bindings.
        if self.input.is_some() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(PickerEvent::Dismissed),
            // ⌘⏎ = secondary confirm (e.g. open in a new window). Unmodified ⏎ = normal confirm.
            "enter" if event.keystroke.modifiers.platform => self.confirm_secondary(cx),
            "enter" => self.confirm(cx),
            "up" => self.move_selection(-1, cx),
            "down" => self.move_selection(1, cx),
            "pageup" => self.select_page(-1, cx),
            "pagedown" => self.select_page(1, cx),
            "home" => self.select_first(cx),
            "end" => self.select_last(cx),
            "backspace" => {
                self.query.pop();
                self.refilter();
                self.emit_highlight(cx);
                cx.notify();
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                if let Some(text) = &event.keystroke.key_char {
                    if !text.is_empty() && !text.chars().any(char::is_control) {
                        self.query.push_str(text);
                        self.refilter();
                        self.emit_highlight(cx);
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl Focusable for Picker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let query_display: SharedString = if self.query.is_empty() {
            self.placeholder.clone()
        } else {
            self.query.clone().into()
        };
        let query_color = if self.query.is_empty() {
            theme.fg2
        } else {
            theme.fg0
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(120.))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            // Click outside the modal (the background) closes it (Dismissed, like Esc).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| cx.emit(PickerEvent::Dismissed)),
            )
            .child(
                div()
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .bg(theme.bg2)
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    // Don't let clicks inside the modal box propagate to the background (would close it).
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _event, _window, cx| cx.stop_propagation()),
                    )
                    // Input row: a bordered field (search icon + input). Same shape as terminal search and the settings search field
                    // (bg1, radius 6, focused border in the project color). Hosts without a field
                    // just draw the typed text.
                    .child(
                        div().p_2().border_b_1().border_color(theme.border).child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .h(px(32.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .bg(theme.bg1)
                                .border_1()
                                .border_color(accent)
                                .cursor(gpui::CursorStyle::IBeam)
                                .child(
                                    svg()
                                        .path("icons/search.svg")
                                        .size(px(14.))
                                        .flex_none()
                                        .text_color(theme.fg2),
                                )
                                .map(|field| match self.input.clone() {
                                    Some(input) => field.child(
                                        div()
                                            .relative()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(20.))
                                            .overflow_hidden()
                                            // The input fills this box (height 20). It collapses to 0 if the parent does not set a height.
                                            .child(input)
                                            .when(self.input_empty, |text| {
                                                // Start to the right of the empty field's caret (at column 0, 2px wide) to avoid overlap.
                                                text.child(
                                                    div()
                                                        .absolute()
                                                        .inset_0()
                                                        .pl(px(4.))
                                                        .flex()
                                                        .items_center()
                                                        .overflow_hidden()
                                                        .text_color(theme.fg2)
                                                        .child(self.placeholder.clone()),
                                                )
                                            }),
                                    ),
                                    None => field.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(query_color)
                                            .child(query_display),
                                    ),
                                }),
                        ),
                    )
                    // List (up to 50 items; scrolls to keep the row selected with ↑↓ in view)
                    .child(
                        div()
                            .relative()
                            .child(
                                div()
                                    .id("picker-list")
                                    .flex()
                                    .flex_col()
                                    .p_1()
                                    .max_h(px(340.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll_handle)
                                    .on_scroll(
                                        cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()),
                                    )
                                    .children(self.filtered.iter().take(50).enumerate().map(
                                        |(row, &item_index)| {
                                            let item = &self.items[item_index];
                                            let is_selected = row == self.selected;
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .px_2()
                                                // Row density (O27, `density`).
                                                .py(row_padding(cx, 4.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                // Mouse click selects and confirms (in addition to keyboard ↑↓/Enter; common to all Pickers).
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        move |this, _event, _window, cx| {
                                                            cx.stop_propagation(); // don't propagate to the background/box handlers
                                                            this.selected = row;
                                                            this.confirm(cx);
                                                        },
                                                    ),
                                                )
                                                .hover(|style| style.bg(theme.bg1))
                                                .text_size(px(12.5))
                                                .text_color(if is_selected {
                                                    theme.fg0
                                                } else {
                                                    theme.fg1
                                                })
                                                .when(is_selected, |element| {
                                                    element.bg(accent.alpha(0.16))
                                                })
                                                // Leading ● (project color, M12-12).
                                                .when_some(item.accent, |element, color| {
                                                    element.child(
                                                        div()
                                                            .size(px(7.))
                                                            .rounded(px(3.5))
                                                            .flex_none()
                                                            .bg(color),
                                                    )
                                                })
                                                .child(item.label.clone())
                                                .when_some(
                                                    item.detail.clone(),
                                                    |element, detail| {
                                                        element.child(
                                                            div()
                                                                .ml_auto()
                                                                .text_color(theme.fg2)
                                                                .text_size(px(11.))
                                                                .child(detail),
                                                        )
                                                    },
                                                )
                                                // Running-thread dot cluster at the right (M12-12).
                                                .when(!item.dots.is_empty(), |element| {
                                                    element.child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(3.))
                                                            .flex_none()
                                                            .children(item.dots.iter().map(
                                                                |color| {
                                                                    div()
                                                                        .size(px(6.))
                                                                        .rounded(px(3.))
                                                                        .flex_none()
                                                                        .bg(*color)
                                                                },
                                                            )),
                                                    )
                                                })
                                        },
                                    ))
                                    // The no-match-only row (⌘P's "Search ignored files too"). It is the only row, so
                                    // show it as selected and confirm with ⏎ / click.
                                    .when_some(
                                        self.fallback_visible()
                                            .then(|| self.fallback_action.clone())
                                            .flatten(),
                                        |list, (_, label)| {
                                            list.child(
                                                div()
                                                    .id("picker-fallback")
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded(px(5.))
                                                    .cursor_pointer()
                                                    .text_size(px(12.5))
                                                    .text_color(theme.fg0)
                                                    .bg(accent.alpha(0.16))
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .text_color(theme.fg2)
                                                            .child("⌕"),
                                                    )
                                                    .child(label)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _event, _window, cx| {
                                                            cx.stop_propagation();
                                                            this.confirm(cx);
                                                        }),
                                                    ),
                                            )
                                        },
                                    ),
                            )
                            .child(scrollbar(
                                "picker-scrollbar",
                                ScrollTarget::Div(self.scroll_handle.clone()),
                                &self.scrollbar,
                                &theme,
                                window,
                            )),
                    ),
            )
    }
}

/// Penalty that pushes `detail` matches ([`PickerItem::match_detail`]) below name matches.
const DETAIL_MATCH_PENALTY: i32 = 1000;

/// Returns the indices of items matching the query, in best-first order (the Picker's refilter core).
/// Rank = fuzzy-match score + [`PickerItem::boost`]. Ties keep the original order (stable sort).
/// Non-matching items never appear, even with a boost.
pub fn rank_items(query: &str, items: &[PickerItem]) -> Vec<usize> {
    let mut scored: Vec<(usize, i32)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            fuzzy_score(query, &item.label)
                .or_else(|| {
                    // Only search the path etc. when the name did not match. Always rank below name matches.
                    item.match_detail
                        .then_some(item.detail.as_ref())
                        .flatten()
                        .and_then(|detail| detail_score(query, detail))
                        .map(|score| score.saturating_sub(DETAIL_MATCH_PENALTY))
                })
                .map(|score| (index, score.saturating_add(item.boost)))
        })
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// Matching on paths etc. ([`PickerItem::match_detail`]). Only matches when the typed word appears verbatim
/// (fuzzy matching would hit scattered characters in long paths, leaving nearly everything for `api`). Matches nearer the end
/// (closer to the folder name) rank higher.
fn detail_score(query: &str, detail: &str) -> Option<i32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let detail = detail.to_lowercase();
    let position = detail.rfind(&query)?;
    let distance_from_end = detail.len() - position - query.len();
    Some(-(distance_from_end as i32) / 4)
}

/// Public wrapper for benchmarks (so examples/bench_fuzzy can measure ⌘P refilter cost).
#[doc(hidden)]
pub fn fuzzy_score_for_bench(query: &str, text: &str) -> Option<i32> {
    fuzzy_score(query, text)
}

/// Simple subsequence fuzzy score. Returns `Some(score)` if every character of query appears in text in order.
/// Rewards consecutive matches and matches near the start. Case-insensitive. An empty query matches everything (score 0).
/// Shared so the Picker (⌘P etc.) and the composer's `/` completion sort the same way.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let text_chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut cursor = 0usize;
    let mut last_match: Option<usize> = None;
    for query_char in query.to_lowercase().chars() {
        let mut matched = None;
        while cursor < text_chars.len() {
            if text_chars[cursor] == query_char {
                matched = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        let position = matched?;
        if last_match == Some(position.wrapping_sub(1)) {
            score += 6; // consecutive-match bonus
        }
        score -= position as i32 / 4; // slight bonus for matches near the start
        last_match = Some(position);
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_subsequence() {
        assert!(fuzzy_score("mn", "main.rs").is_some());
        assert!(fuzzy_score("xyz", "main.rs").is_none());
        assert_eq!(fuzzy_score("", "anything"), Some(0));
    }

    /// PageUp / PageDown and Home / End (keys via `on_key_down`; methods are called directly from tests).
    /// One page = 10 rows; stops at the edge (unlike the wrapping ↑↓).
    #[gpui::test]
    fn picker_page_and_end_keys_move_the_selection(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let list: Vec<PickerItem> = (0..37)
                .map(|index| PickerItem::new(index, format!("item {index}")))
                .collect();
            let picker = cx.new(|cx| {
                Picker::new(
                    "search",
                    list,
                    Theme::dark(),
                    gpui::hsla(0.5, 0.5, 0.5, 1.0),
                    cx,
                )
            });
            picker.update(cx, |picker, cx| {
                assert_eq!(picker.filtered.len(), 37);
                assert_eq!(picker.selected, 0);

                picker.select_page_down(cx);
                assert_eq!(picker.selected, 10);
                picker.select_page_down(cx);
                assert_eq!(picker.selected, 20);

                picker.select_last(cx);
                assert_eq!(picker.selected, 36);
                picker.select_page_down(cx);
                assert_eq!(picker.selected, 36, "Stops at the edge");

                picker.select_page_up(cx);
                assert_eq!(picker.selected, 26);

                picker.select_first(cx);
                assert_eq!(picker.selected, 0);
                picker.select_page_up(cx);
                assert_eq!(picker.selected, 0, "Stops at the start");
            });
        });
    }

    fn items(labels: &[(&str, i32)]) -> Vec<PickerItem> {
        labels
            .iter()
            .enumerate()
            .map(|(id, (label, boost))| PickerItem::new(id, *label).with_boost(*boost))
            .collect()
    }

    /// ⌘P ordering (D19): boosts (recently opened = +, ignored = −) are added to the score;
    /// with an empty query, order follows the boosts (ties keep the original order). Non-matching items never appear, even with a boost.
    #[test]
    fn rank_items_adds_boost_to_the_fuzzy_score() {
        let list = items(&[
            ("src/a.rs", 0),
            ("src/main.rs", 0),
            ("src/recent.rs", 10_000),
            ("build/ignored.rs", -10_000),
        ]);
        assert_eq!(rank_items("", &list), vec![2, 0, 1, 3]);
        assert_eq!(
            rank_items("rs", &list).first(),
            Some(&2),
            "Recently opened files come first"
        );
        assert_eq!(
            rank_items("rs", &list).last(),
            Some(&3),
            "Ignored files come last"
        );
        assert_eq!(
            rank_items("main", &list),
            vec![1],
            "Non-matching items do not appear"
        );
    }

    /// Recently used items (`match_detail`): a name miss can still match on the path. Name matches always rank above.
    /// Items without the mark (e.g. ⌘P) are not searched by path.
    #[test]
    fn rank_items_matches_detail_only_when_asked() {
        let list = vec![
            PickerItem::new(0, "api")
                .with_detail("/Users/me/Work/mycoder-api")
                .with_match_detail(),
            PickerItem::new(1, "mycoder")
                .with_detail("/Users/me/Work/mycoder")
                .with_match_detail(),
            PickerItem::new(2, "notes").with_detail("/Users/me/mycoder-notes"),
        ];
        assert_eq!(
            rank_items("mycoder", &list),
            vec![1, 0],
            "Name matches first, path-only matches below, unmarked items do not appear"
        );
        assert_eq!(
            rank_items("work", &list),
            vec![1, 0],
            "Matches a name in the middle of a folder path; matches nearer the folder name rank higher"
        );
        assert_eq!(
            rank_items("mwk", &list),
            Vec::<usize>::new(),
            "Paths do not match scattered characters"
        );
    }

    #[test]
    fn contiguous_scores_higher_than_scattered() {
        let contiguous = fuzzy_score("main", "main.rs").unwrap();
        let scattered = fuzzy_score("main", "m-a-i-n.rs").unwrap();
        assert!(
            contiguous > scattered,
            "Consecutive matches score higher than scattered ones"
        );
    }
}
