//! Keyboard model for the Settings surface.
//!
//! One selection lives over either the left nav or the current page's interactive controls. Rows
//! register themselves while they are built ([`FocusState::register`]) and get back whether they
//! are the selected stop, so the same render pass both collects the order and draws the ring.
//!
//! Activation goes through one dispatch point ([`SettingsView::activate`]): every
//! [`FocusAction`] calls the same method as the control's mouse handler, never a copy of it.
//! Key handling is installed on the focused pane (`SettingsView::on_settings_key_down`):
//!
//! - ↑ / ↓ (and Home / End): move the selection
//! - Enter / Space: activate the selected control
//! - ← / → or Tab: switch between the nav and the page
//! - Esc: close Settings (emits [`SettingsViewEvent::Close`])
//! - PageUp / PageDown (and ⌃↑ / ⌃↓): scroll the page (bound in the keymap)

use super::*;
use gpui::{BoxShadow, KeyDownEvent, Styled};
use std::cell::RefCell;

/// Which list owns the keyboard selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusZone {
    Nav,
    Page,
}

/// A page action: the same work the control's mouse handler does.
pub(crate) type RowAction =
    Box<dyn FnOnce(&mut SettingsView, &mut Window, &mut Context<SettingsView>)>;

/// What Enter / Space does on the selected control.
pub(crate) enum FocusAction {
    /// Open a page from the nav.
    OpenPage(SettingsPage),
    /// Flip a bool preference ([`SettingsView::toggle_pref`]).
    Toggle { key: &'static str, value: bool },
    /// Pick a segmented value ([`SettingsView::choose_segment`]).
    Segment {
        key: &'static str,
        value: &'static str,
    },
    /// Pick a numeric choice ([`SettingsView::choose_number`]).
    Number { key: &'static str, value: i64 },
    /// Step a numeric preference ([`SettingsView::step_pref`]).
    Step {
        key: &'static str,
        target: f64,
        is_int: bool,
    },
    /// A page-specific action. The closure is the same one its mouse handler runs.
    Run(RowAction),
}

/// One stop in the keyboard order.
pub(crate) struct FocusEntry {
    action: FocusAction,
}

impl FocusEntry {
    fn new(action: FocusAction) -> Self {
        Self { action }
    }

    /// Placeholder left behind when a stop is taken for activation (no-op if pressed again before
    /// the next render rebuilds the list).
    fn noop() -> Self {
        Self::new(FocusAction::Run(Box::new(|_, _, _| {})))
    }
}

/// Selection state shared by the nav and the page. Entries are rebuilt every render; only the
/// selected indices survive between frames.
pub(crate) struct FocusState {
    zone: FocusZone,
    nav_index: usize,
    page_index: usize,
    nav: RefCell<Vec<FocusEntry>>,
    page: RefCell<Vec<FocusEntry>>,
    /// The pane had keyboard focus in the frame being built. Rings show only then.
    active: bool,
    /// Stops are collected only outside search (the page is replaced by results while searching).
    collecting: bool,
}

impl FocusState {
    pub(crate) fn new() -> Self {
        Self {
            zone: FocusZone::Page,
            nav_index: 0,
            page_index: 0,
            nav: RefCell::new(Vec::new()),
            page: RefCell::new(Vec::new()),
            active: false,
            collecting: true,
        }
    }

    /// Back to the first page stop when Settings is (re)opened.
    pub(crate) fn reset(&mut self) {
        self.zone = FocusZone::Page;
        self.nav_index = 0;
        self.page_index = 0;
    }

    /// Start a render: drop last frame's stops and record whether the pane is focused.
    pub(crate) fn begin_frame(&mut self, focused: bool, searching: bool) {
        self.active = focused;
        self.collecting = !searching;
        self.nav.get_mut().clear();
        self.page.get_mut().clear();
    }

    /// The page changed: its control list is different, so start it from the top.
    pub(crate) fn page_changed(&mut self) {
        self.page_index = 0;
    }

    fn entries(&self, zone: FocusZone) -> &RefCell<Vec<FocusEntry>> {
        match zone {
            FocusZone::Nav => &self.nav,
            FocusZone::Page => &self.page,
        }
    }

    fn index(&self, zone: FocusZone) -> usize {
        match zone {
            FocusZone::Nav => self.nav_index,
            FocusZone::Page => self.page_index,
        }
    }

    fn set_index(&mut self, zone: FocusZone, index: usize) {
        match zone {
            FocusZone::Nav => self.nav_index = index,
            FocusZone::Page => self.page_index = index,
        }
    }

    pub(crate) fn len(&self, zone: FocusZone) -> usize {
        self.entries(zone).borrow().len()
    }

    /// Selected index, clamped to the stops that exist in this frame.
    fn selected(&self, zone: FocusZone) -> usize {
        let len = self.len(zone);
        if len == 0 {
            0
        } else {
            self.index(zone).min(len - 1)
        }
    }

    /// Register one stop; returns whether it is selected (the caller draws the ring).
    pub(crate) fn register(&self, zone: FocusZone, action: FocusAction) -> bool {
        if !self.collecting {
            return false;
        }
        let index = {
            let mut entries = self.entries(zone).borrow_mut();
            let index = entries.len();
            entries.push(FocusEntry::new(action));
            index
        };
        self.active && self.zone == zone && self.selected(zone) == index
    }

    #[cfg(test)]
    pub(crate) fn zone(&self) -> FocusZone {
        self.zone
    }

    /// ↑ / ↓: move by `delta`, clamped at both ends. Returns whether there was anywhere to move.
    pub(crate) fn move_selection(&mut self, delta: isize) -> bool {
        let len = self.len(self.zone);
        if len == 0 {
            return false;
        }
        let next = self
            .selected(self.zone)
            .saturating_add_signed(delta)
            .min(len - 1);
        self.set_index(self.zone, next);
        true
    }

    /// Home / End.
    pub(crate) fn select_edge(&mut self, last: bool) -> bool {
        let len = self.len(self.zone);
        if len == 0 {
            return false;
        }
        self.set_index(self.zone, if last { len - 1 } else { 0 });
        true
    }

    pub(crate) fn enter_zone(&mut self, zone: FocusZone) {
        self.zone = zone;
    }

    pub(crate) fn toggle_zone(&mut self) {
        self.zone = match self.zone {
            FocusZone::Nav => FocusZone::Page,
            FocusZone::Page => FocusZone::Nav,
        };
    }

    /// Take the selected stop out for activation (the next render rebuilds it).
    fn take_selected(&mut self) -> Option<FocusEntry> {
        let index = self.selected(self.zone);
        let mut entries = self.entries(self.zone).borrow_mut();
        entries
            .get_mut(index)
            .map(|slot| std::mem::replace(slot, FocusEntry::noop()))
    }
}

impl SettingsView {
    /// Register a control in the current page's keyboard order.
    pub(crate) fn focus_stop(&self, action: FocusAction) -> bool {
        self.focus.register(FocusZone::Page, action)
    }

    /// Register a nav row.
    pub(crate) fn nav_stop(&self, page: SettingsPage) -> bool {
        self.focus
            .register(FocusZone::Nav, FocusAction::OpenPage(page))
    }

    /// Register a page action. The closure is the same one the mouse handler runs.
    pub(crate) fn focus_run(
        &self,
        action: impl FnOnce(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    ) -> bool {
        self.focus
            .register(FocusZone::Page, FocusAction::Run(Box::new(action)))
    }

    /// Register a control in the keyboard order and draw the ring on it when it is selected.
    pub(crate) fn focusable<E: Styled>(
        &self,
        action: impl FnOnce(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
        element: E,
    ) -> E {
        let selected = self.focus_run(action);
        self.focus_ring(selected, element)
    }

    /// Remember what had focus before Settings opened, so closing can give it back.
    pub fn remember_return_focus(&mut self, handle: Option<gpui::FocusHandle>) {
        self.return_focus = handle;
    }

    /// Hand the remembered handle back (the shell restores focus).
    pub(crate) fn take_return_focus(&mut self) -> Option<gpui::FocusHandle> {
        self.return_focus.take()
    }

    /// Give focus back to where Settings was opened from (nothing happens if it was not recorded).
    pub fn restore_return_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.take_return_focus() {
            window.focus(&handle, cx);
        }
    }

    /// Accent ring around the selected control (shadow, so the layout doesn't shift).
    pub(crate) fn focus_ring<E: Styled>(&self, selected: bool, element: E) -> E {
        if selected {
            element.shadow(vec![BoxShadow::new(px(0.), px(0.), self.accent)
                .spread_radius(px(2.))
                .blur_radius(px(1.))])
        } else {
            element
        }
    }

    /// Run the selected control (Enter / Space). One dispatch point: each arm calls the same
    /// method as that control's mouse handler.
    pub(crate) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.focus.take_selected() else {
            return;
        };
        match entry.action {
            FocusAction::OpenPage(page) => {
                self.focus.enter_zone(FocusZone::Page);
                self.open_page(page, cx);
            }
            FocusAction::Toggle { key, value } => self.toggle_pref(key, value, cx),
            FocusAction::Segment { key, value } => self.choose_segment(key, value, cx),
            FocusAction::Number { key, value } => self.choose_number(key, value, cx),
            FocusAction::Step {
                key,
                target,
                is_int,
            } => self.step_pref(key, target, is_int, cx),
            FocusAction::Run(run) => run(self, window, cx),
        }
    }

    /// Keys that the Settings keymap leaves unbound (arrows, Enter / Space, Esc, Tab).
    pub(crate) fn on_settings_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // While a text field inside Settings has focus, keys other than Esc belong to it: typing
        // a space must not activate the selected control.
        let owns_keys = self.focus_handle.is_focused(window);
        let handled = match event.keystroke.key.as_str() {
            "escape" => {
                // Hand focus back to where Settings was opened from before the shell hides it.
                self.restore_return_focus(window, cx);
                cx.emit(SettingsViewEvent::Close);
                true
            }
            _ if !owns_keys => false,
            "up" => self.focus.move_selection(-1),
            "down" => self.focus.move_selection(1),
            "left" => {
                self.focus.enter_zone(FocusZone::Nav);
                true
            }
            "right" => {
                self.focus.enter_zone(FocusZone::Page);
                true
            }
            "tab" => {
                self.focus.toggle_zone();
                true
            }
            "enter" | "space" => {
                self.activate(window, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }
}
