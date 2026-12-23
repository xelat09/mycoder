use super::*;
use gpui::{AccessibleAction, Role};

/// Rows drawn at once (the list scrolls; the rest stay out of the element tree).
const MAX_ROWS: usize = 50;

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
        self.selection_changed(cx);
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
        self.selection_changed(cx);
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
        self.selection_changed(cx);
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
        self.refilter_and_notify(cx);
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
        self.refilter_and_notify(cx);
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

    /// Keeps the selected row in view, tells the host and redraws.
    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        self.scroll_handle.scroll_to_item(self.selected);
        self.emit_highlight(cx);
        cx.notify();
    }

    /// Re-filters after the query or items changed, keeps the highlight in sync and redraws.
    fn refilter_and_notify(&mut self, cx: &mut Context<Self>) {
        self.refilter();
        self.emit_highlight(cx);
        cx.notify();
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
        self.selection_changed(cx);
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
                self.refilter_and_notify(cx);
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                if let Some(text) = &event.keystroke.key_char {
                    if !text.is_empty() && !text.chars().any(char::is_control) {
                        self.query.push_str(text);
                        self.refilter_and_notify(cx);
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
        let picker = cx.entity();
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
        let row_count = self.filtered.len().min(MAX_ROWS);

        div()
            .id("picker-root")
            .role(Role::Dialog)
            .aria_label(self.placeholder.clone())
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
                                .id("picker-input")
                                .role(Role::SearchInput)
                                .aria_label(self.placeholder.clone())
                                .aria_placeholder(self.placeholder.clone())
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
                    // List (up to MAX_ROWS items; scrolls to keep the row selected with ↑↓ in view)
                    .child(
                        div()
                            .relative()
                            .child(
                                div()
                                    .id("picker-list")
                                    .role(Role::ListBox)
                                    .aria_label(self.placeholder.clone())
                                    .flex()
                                    .flex_col()
                                    .p_1()
                                    .max_h(px(340.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll_handle)
                                    .on_scroll(
                                        cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()),
                                    )
                                    .children(self.filtered.iter().take(MAX_ROWS).enumerate().map(
                                        |(row, &item_index)| {
                                            let item = &self.items[item_index];
                                            let is_selected = row == self.selected;
                                            div()
                                                .id(("picker-row", item.id))
                                                .role(Role::ListBoxOption)
                                                .aria_label(item.label.clone())
                                                .aria_selected(is_selected)
                                                .aria_position_in_set(row + 1)
                                                .aria_size_of_set(row_count)
                                                .on_a11y_action(AccessibleAction::Click, {
                                                    let picker = picker.clone();
                                                    move |_, _, cx| {
                                                        picker.update(cx, |picker, cx| {
                                                            picker.selected = row;
                                                            picker.confirm(cx);
                                                        })
                                                    }
                                                })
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
                                        self.fallback_action
                                            .clone()
                                            .filter(|_| self.fallback_visible()),
                                        |list, (_, label)| {
                                            list.child(
                                                div()
                                                    .id("picker-fallback")
                                                    .role(Role::ListBoxOption)
                                                    .aria_label(label.clone())
                                                    .aria_selected(true)
                                                    .on_a11y_action(AccessibleAction::Click, {
                                                        let picker = picker.clone();
                                                        move |_, _, cx| {
                                                            picker.update(cx, |picker, cx| {
                                                                picker.confirm(cx)
                                                            })
                                                        }
                                                    })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// PageUp / PageDown and Home / End (keys via `on_key_down`; methods are called directly from tests).
    /// One page = 10 rows; stops at the edge (unlike the wrapping ↑↓).
    #[gpui::test]
    fn page_and_end_keys_move_the_selection(cx: &mut gpui::TestAppContext) {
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

    /// The list and its rows reach the accessibility tree: a labeled listbox of options,
    /// with the highlighted row reported as selected.
    #[gpui::test]
    fn rows_reach_the_accessibility_tree(cx: &mut gpui::TestAppContext) {
        let items = vec![
            PickerItem::new(0, "main.rs").with_detail("src/main.rs"),
            PickerItem::new(1, "lib.rs"),
        ];
        let (_, cx) = cx.add_window_view(|_, cx| {
            Picker::new(
                "Search files",
                items,
                Theme::dark(),
                gpui::hsla(0.5, 0.5, 0.5, 1.0),
                cx,
            )
        });
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("a tree was captured");
        assert!(json.contains("\"role\": \"ListBox\""), "{json}");
        assert!(json.contains("\"role\": \"ListBoxOption\""), "{json}");
        assert!(json.contains("\"role\": \"Dialog\""), "{json}");
        assert!(json.contains("\"role\": \"SearchInput\""), "{json}");
        assert!(json.contains("\"label\": \"main.rs\""), "{json}");
        assert!(json.contains("\"label\": \"lib.rs\""), "{json}");
        assert!(json.contains("\"selected\": true"), "{json}");
        assert!(json.contains("\"selected\": false"), "{json}");
        // Rows are activatable by a screen reader even though they only listen to mouse-down.
        assert!(json.contains("\"Click\""), "{json}");
    }
}
