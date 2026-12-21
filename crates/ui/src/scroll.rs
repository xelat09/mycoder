//! scroll — keyboard scrolling and auto-hiding scrollbars (vertical and horizontal).
//!
//! Scrollable surfaces use one of three handles ([`ScrollHandle`] / [`ListState`] / custom state).
//! We absorb them into [`ScrollTarget`] here, gathering the six key actions (PageUp / PageDown, Home / End, ⌃↑ / ⌃↓)
//! and the thumb's drawing and dragging in one place.
//!
//! Key bindings live in the default keymap (`keymap_core::DEFAULT_KEYMAP_JSON`).
//! Each surface only needs [`on_scroll_actions`] once on its root; even when focus is on a child (an input),
//! the actions bubble up and arrive.
//!
//! The thumb **hides automatically**: shown only when the scroll position changes, on hover, or during a drag,
//! then fades out 900ms after motion stops (stays visible while hovering / dragging).
//! Frames are requested via `Window::request_animation_frame` only during the fade
//! (the request is made inside the canvas paint, so it is safe even from a non-render assembly).
//!
//! The vertical bar (right edge) and horizontal bar (bottom edge) are the same component on different axes ([`scrollbar`] / [`scrollbar_horizontal`]).
//! Surfaces with their own scroll state (the editor's `scroll_top` / `scroll_left`)
//! pass a snapshot of the values and a write-back closure via [`DelegateTarget`].

use gpui::{
    actions, canvas, div, prelude::*, px, App, Bounds, Context, IntoElement, ListOffset, ListState,
    MouseButton, Orientation, Pixels, Point, Role, ScrollHandle, Window,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use theme_core::Theme;

actions!(
    ui,
    [
        /// One page up (PageUp).
        ScrollPageUp,
        /// One page down (PageDown).
        ScrollPageDown,
        /// One line up (⌃↑).
        ScrollLineUp,
        /// One line down (⌃↓).
        ScrollLineDown,
        /// To the start (Home).
        ScrollToTop,
        /// To the end (End).
        ScrollToBottom,
    ]
);

/// Distance for one line (px). Line heights differ per surface, so use a small fixed readable value.
const LINE_STEP: f32 = 48.0;
/// Overlap kept on a page move (so context before/after is not lost). Editor paging uses the same value.
pub const PAGE_OVERLAP: f32 = 0.1;
/// Time the thumb stays visible. Opaque for the first 55%, then fades.
const FADE: Duration = Duration::from_millis(900);
const FULL_OPACITY_FRACTION: f32 = 0.55;
/// Hit-test width (hover / drag). The visible thumb is drawn thin, centered in this.
const TRACK_WIDTH: f32 = 12.0;
const THUMB_WIDTH: f32 = 6.0;
const MIN_THUMB: f32 = 24.0;

/// Absorbs the differences between scroll-surface handles.
#[derive(Clone, Debug)]
pub enum ScrollTarget {
    /// A div with `overflow_y_scroll` + `track_scroll` (settings, thread list, explorer, etc.).
    /// For `uniform_list`, pass a clone of `UniformListScrollHandle`'s `base_handle`.
    Div(ScrollHandle),
    /// A variable-height [`ListState`] (transcript, herd).
    List(ListState),
    /// A surface with its own scroll state (the editor). Values are a snapshot rebuilt on each render.
    Delegate(DelegateTarget),
}

/// Contents of [`ScrollTarget::Delegate`]. offset / max / viewport are values for that frame;
/// write-back goes through `apply` (updates the surface's entity and notifies).
#[derive(Clone)]
pub struct DelegateTarget {
    offset: f32,
    max_offset: f32,
    viewport: f32,
    apply: Rc<dyn Fn(f32, &mut App)>,
}

impl std::fmt::Debug for DelegateTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelegateTarget")
            .field("offset", &self.offset)
            .field("max_offset", &self.max_offset)
            .field("viewport", &self.viewport)
            .finish_non_exhaustive()
    }
}

impl DelegateTarget {
    /// `apply` receives the new clamped offset (in px; 0 = start).
    pub fn new(
        offset: f32,
        max_offset: f32,
        viewport: f32,
        apply: impl Fn(f32, &mut App) + 'static,
    ) -> Self {
        Self {
            offset,
            max_offset,
            viewport,
            apply: Rc::new(apply),
        }
    }
}

impl ScrollTarget {
    /// Current scroll position (px; 0 = start).
    fn offset(&self) -> f32 {
        let offset = match self {
            Self::Div(handle) => -handle.offset().y,
            Self::List(list) => -list.scroll_px_offset_for_scrollbar().y,
            Self::Delegate(delegate) => px(delegate.offset),
        };
        f32::from(offset).max(0.0)
    }

    /// Maximum scroll amount (px). 0 if the content fits.
    fn max_offset(&self) -> f32 {
        let max = match self {
            Self::Div(handle) => handle.max_offset().y,
            Self::List(list) => list.max_offset_for_scrollbar().y,
            Self::Delegate(delegate) => px(delegate.max_offset),
        };
        f32::from(max).max(0.0)
    }

    /// Visible extent (px; length along the scroll axis).
    fn viewport_size(&self) -> f32 {
        let size = match self {
            Self::Div(handle) => handle.bounds().size.height,
            Self::List(list) => list.viewport_bounds().size.height,
            Self::Delegate(delegate) => px(delegate.viewport),
        };
        f32::from(size).max(0.0)
    }

    pub fn page_up(&self, cx: &mut App) {
        let step = self.viewport_size() * (1.0 - PAGE_OVERLAP);
        self.scroll_by(-step.max(1.0), cx);
    }

    pub fn page_down(&self, cx: &mut App) {
        let step = self.viewport_size() * (1.0 - PAGE_OVERLAP);
        self.scroll_by(step.max(1.0), cx);
    }

    pub fn line_up(&self, cx: &mut App) {
        self.scroll_by(-LINE_STEP, cx);
    }

    pub fn line_down(&self, cx: &mut App) {
        self.scroll_by(LINE_STEP, cx);
    }

    pub fn to_top(&self, cx: &mut App) {
        match self {
            // With unmeasured items, ListState's px-based jump is off, so jump to the start by item index.
            Self::List(list) => list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            }),
            Self::Div(_) | Self::Delegate(_) => self.set_offset(0.0, cx),
        }
    }

    pub fn to_bottom(&self, cx: &mut App) {
        match self {
            Self::List(list) => list.scroll_to_end(),
            Self::Div(_) | Self::Delegate(_) => self.set_offset(self.max_offset(), cx),
        }
    }

    fn scroll_by(&self, delta: f32, cx: &mut App) {
        if delta == 0.0 {
            return;
        }
        match self {
            Self::List(list) => list.scroll_by(px(delta)),
            Self::Div(handle) => {
                let x = handle.offset().x;
                let next = (self.offset() + delta).clamp(0.0, self.max_offset());
                handle.set_offset(Point::new(x, px(-next)));
            }
            Self::Delegate(delegate) => {
                let next = (delegate.offset + delta).clamp(0.0, delegate.max_offset);
                (delegate.apply)(next, cx);
            }
        }
    }

    fn set_offset(&self, offset: f32, cx: &mut App) {
        let offset = offset.clamp(0.0, self.max_offset());
        match self {
            Self::List(list) => {
                list.set_offset_from_scrollbar(Point::new(px(0.), px(-offset)));
            }
            Self::Div(handle) => {
                let x = handle.offset().x;
                handle.set_offset(Point::new(x, px(-offset)));
            }
            Self::Delegate(delegate) => {
                (delegate.apply)(offset, cx);
            }
        }
    }

    /// Starts a thumb drag. For `ListState`, fix the content height so a re-measure
    /// does not make the thumb jump away.
    fn drag_started(&self) {
        if let Self::List(list) = self {
            list.scrollbar_drag_started();
        }
    }

    fn drag_ended(&self) {
        if let Self::List(list) = self {
            list.scrollbar_drag_ended();
        }
    }
}

/// Auto-hiding scrollbar state, one per surface.
///
/// It is an `Rc<RefCell<...>>`, so it can be cloned into event handlers. The view
/// can redraw from the bar's own hover / drag alone, without `cx.notify()`.
#[derive(Clone, Debug, Default)]
pub struct ScrollbarState(Rc<RefCell<ScrollbarInner>>);

#[derive(Debug)]
struct ScrollbarInner {
    /// Last observed scroll position (px). A change counts as motion.
    last_offset: f32,
    /// Time of last motion. `None` = never moved yet (hidden initially).
    last_moved: Option<Instant>,
    hovering: bool,
    dragging: bool,
    /// Pointer position when the drag started (along the scroll axis: y for vertical, x for horizontal).
    drag_start_pos: f32,
    drag_start_offset: f32,
    drag_travel: f32,
    drag_moved: f32,
    /// Whether we already requested one next frame while viewport was 0 (before layout).
    layout_frame_requested: bool,
    /// The bar's on-screen position (to tell whether a track click is on the thumb).
    track_bounds: Option<Bounds<Pixels>>,
}

impl Default for ScrollbarInner {
    fn default() -> Self {
        Self {
            last_offset: 0.0,
            last_moved: None,
            hovering: false,
            dragging: false,
            drag_start_pos: 0.0,
            drag_start_offset: 0.0,
            drag_travel: 1.0,
            drag_moved: 0.0,
            layout_frame_requested: false,
            track_bounds: None,
        }
    }
}

impl ScrollbarState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observes the scroll position (call on every render). Re-shows the thumb if it moved.
    fn observe(&self, offset: f32) {
        let mut inner = self.0.borrow_mut();
        if (inner.last_offset - offset).abs() < 0.5 {
            return;
        }
        inner.last_offset = offset;
        inner.last_moved = Some(Instant::now());
    }

    fn is_active(&self) -> bool {
        let inner = self.0.borrow();
        inner.hovering || inner.dragging
    }

    fn opacity(&self, now: Instant) -> f32 {
        let inner = self.0.borrow();
        if inner.hovering || inner.dragging {
            return 1.0;
        }
        let Some(last_moved) = inner.last_moved else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(last_moved).as_secs_f32();
        let progress = elapsed / FADE.as_secs_f32();
        if progress >= 1.0 {
            0.0
        } else if progress <= FULL_OPACITY_FRACTION {
            1.0
        } else {
            ((1.0 - progress) / (1.0 - FULL_OPACITY_FRACTION)).clamp(0.0, 1.0)
        }
    }

    fn set_hovering(&self, hovering: bool) -> bool {
        let mut inner = self.0.borrow_mut();
        if inner.hovering == hovering {
            return false;
        }
        inner.hovering = hovering;
        // Show immediately on hover; restart the fade when the pointer leaves (stays visible while dragging).
        if hovering || !inner.dragging {
            inner.last_moved = Some(Instant::now());
        }
        true
    }

    /// Starts a drag. `pos` is the pointer's scroll-axis coordinate (y vertical / x horizontal).
    fn begin_drag(&self, pos: f32, offset: f32, travel: f32) {
        let mut inner = self.0.borrow_mut();
        inner.dragging = true;
        inner.drag_start_pos = pos;
        inner.drag_start_offset = offset;
        inner.drag_travel = travel.max(1.0);
        inner.drag_moved = 0.0;
        inner.last_moved = Some(Instant::now());
    }

    /// Mouse position during a drag → new scroll position. `None` if not dragging.
    fn drag_to(&self, pos: f32, max_offset: f32) -> Option<f32> {
        let mut inner = self.0.borrow_mut();
        if !inner.dragging {
            return None;
        }
        let delta = pos - inner.drag_start_pos;
        inner.drag_moved = inner.drag_moved.max(delta.abs());
        inner.last_moved = Some(Instant::now());
        Some(
            (inner.drag_start_offset + delta / inner.drag_travel * max_offset)
                .clamp(0.0, max_offset),
        )
    }

    /// Ends a drag. Returns `true` if a drag was actually in progress.
    fn end_drag(&self) -> bool {
        let mut inner = self.0.borrow_mut();
        if !inner.dragging {
            return false;
        }
        inner.dragging = false;
        inner.last_moved = Some(Instant::now());
        true
    }

    fn set_track_bounds(&self, bounds: Bounds<Pixels>) {
        self.0.borrow_mut().track_bounds = Some(bounds);
    }

    fn track_bounds(&self) -> Option<Bounds<Pixels>> {
        self.0.borrow().track_bounds
    }

    /// If viewport is still 0 (before layout), request one next frame.
    fn request_layout_frame(&self, viewport: f32) -> bool {
        let mut inner = self.0.borrow_mut();
        if viewport > 0.5 {
            inner.layout_frame_requested = false;
            return false;
        }
        if inner.layout_frame_requested {
            return false;
        }
        inner.layout_frame_requested = true;
        true
    }
}

/// Bar orientation. Vertical = right edge, y axis; horizontal = bottom edge, x axis. Size math is shared (think in axis lengths).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    /// Extracts this axis's coordinate from the pointer position.
    fn coordinate(self, position: Point<Pixels>) -> f32 {
        match self {
            Self::Vertical => f32::from(position.y),
            Self::Horizontal => f32::from(position.x),
        }
    }

    /// Start of this axis in the track bounds (vertical = top, horizontal = left).
    fn track_start(self, bounds: &Bounds<Pixels>) -> f32 {
        match self {
            Self::Vertical => f32::from(bounds.top()),
            Self::Horizontal => f32::from(bounds.left()),
        }
    }
}

/// Auto-hiding vertical scrollbar (12px at the right edge). Wrap the scroll surface in `relative()`,
/// then place this as its child.
pub fn scrollbar(
    id: &'static str,
    target: ScrollTarget,
    state: &ScrollbarState,
    theme: &Theme,
    window: &mut Window,
) -> gpui::AnyElement {
    scrollbar_for_axis(Axis::Vertical, id, target, state, theme, window)
}

/// Auto-hiding horizontal scrollbar (12px at the bottom). Same component as vertical, on a different axis.
/// Draws nothing if the content fits the width (max_offset == 0).
pub fn scrollbar_horizontal(
    id: &'static str,
    target: ScrollTarget,
    state: &ScrollbarState,
    theme: &Theme,
    window: &mut Window,
) -> gpui::AnyElement {
    scrollbar_for_axis(Axis::Horizontal, id, target, state, theme, window)
}

fn scrollbar_for_axis(
    axis: Axis,
    id: &'static str,
    target: ScrollTarget,
    state: &ScrollbarState,
    theme: &Theme,
    _window: &mut Window,
) -> gpui::AnyElement {
    let offset = target.offset();
    state.observe(offset);
    let max_offset = target.max_offset();
    let viewport = target.viewport_size();
    // Before layout (viewport still 0), request one next frame. Frame requests can only
    // be made inside paint (calling from non-render assembly trips a gpui assert),
    // so do it in the canvas paint below (always reached during render).
    let need_layout_frame = state.request_layout_frame(viewport);
    if viewport <= 0.5 || max_offset <= 0.5 {
        // Nothing visible. Place only a transparent canvas and request a next frame if needed.
        return div()
            .absolute()
            .when(axis == Axis::Vertical, |element| {
                element.top_0().right_0().bottom_0().w(px(TRACK_WIDTH))
            })
            .when(axis == Axis::Horizontal, |element| {
                element.bottom_0().left_0().right_0().h(px(TRACK_WIDTH))
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if need_layout_frame {
                            window.request_animation_frame();
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element();
    }

    let content = viewport + max_offset;
    let thumb_size = (viewport * viewport / content).clamp(MIN_THUMB.min(viewport), viewport);
    let travel = (viewport - thumb_size).max(0.0);
    let thumb_pos = (offset / max_offset).clamp(0.0, 1.0) * travel;
    let opacity = state.opacity(Instant::now());
    // Run frames only during the fade. Stop while hovering / dragging (motion arrives via events).
    let fading = opacity > 0.0 && !state.is_active();

    let active = state.is_active();
    let track_color = theme.bg2.opacity(if active { 0.55 } else { 0.0 });
    let thumb_color = if active {
        theme.fg1.opacity(0.8)
    } else {
        theme.fg2.opacity(0.75)
    };
    let thumb_pos = px(thumb_pos);
    let thumb_size = px(thumb_size);
    let drag_travel = travel;
    let drag_offset = offset;
    let drag_max = max_offset;

    let hover_state = state.clone();
    let down_state = state.clone();
    let down_target = target.clone();
    let move_state = state.clone();
    let move_target = target.clone();
    let up_state = state.clone();
    let up_target = target.clone();
    let out_state = state.clone();
    let out_target = target.clone();
    let canvas_state = state.clone();

    let container = div().id(id).absolute();
    let container = match axis {
        Axis::Vertical => container.top_0().right_0().bottom_0().w(px(TRACK_WIDTH)),
        Axis::Horizontal => container.bottom_0().left_0().right_0().h(px(TRACK_WIDTH)),
    }
    .bg(track_color)
    // Scroll bars are exposed as such, with their axis and position, so a screen reader can
    // report where in the surface it is (the thumb itself is painted, not an element).
    .role(Role::ScrollBar)
    .aria_orientation(match axis {
        Axis::Vertical => Orientation::Vertical,
        Axis::Horizontal => Orientation::Horizontal,
    })
    .aria_min_numeric_value(0.0)
    .aria_max_numeric_value(max_offset as f64)
    .aria_numeric_value(offset as f64);
    container
        .on_hover(move |hovered, window, _| {
            if hover_state.set_hovering(*hovered) {
                window.refresh();
            }
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            let pos = axis.coordinate(event.position);
            let track_start = down_state
                .track_bounds()
                .map_or(0.0, |bounds| axis.track_start(&bounds));
            let thumb_start = track_start + f32::from(thumb_pos);
            let thumb_end = thumb_start + f32::from(thumb_size);
            if pos >= thumb_start && pos <= thumb_end {
                down_state.begin_drag(pos, drag_offset, drag_travel);
                down_target.drag_started();
            } else if pos < thumb_start {
                down_target.page_up(cx);
            } else {
                down_target.page_down(cx);
            }
            window.refresh();
        })
        .on_mouse_move(move |event, window, cx| {
            let pos = axis.coordinate(event.position);
            if let Some(offset) = move_state.drag_to(pos, drag_max) {
                move_target.set_offset(offset, cx);
                window.refresh();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, window, _| {
            if up_state.end_drag() {
                up_target.drag_ended();
            }
            window.refresh();
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
            if out_state.end_drag() {
                out_target.drag_ended();
            }
            window.refresh();
        })
        .child(
            canvas(
                move |bounds, _, _| canvas_state.set_track_bounds(bounds),
                move |_, _, window, _| {
                    if fading {
                        window.request_animation_frame();
                    }
                },
            )
            .size_full(),
        )
        .child(
            match axis {
                Axis::Vertical => div()
                    .absolute()
                    .right(px((TRACK_WIDTH - THUMB_WIDTH) / 2.0))
                    .top(thumb_pos)
                    .w(px(THUMB_WIDTH))
                    .h(thumb_size)
                    .rounded(px(THUMB_WIDTH / 2.0)),
                Axis::Horizontal => div()
                    .absolute()
                    .bottom(px((TRACK_WIDTH - THUMB_WIDTH) / 2.0))
                    .left(thumb_pos)
                    .h(px(THUMB_WIDTH))
                    .w(thumb_size)
                    .rounded(px(THUMB_WIDTH / 2.0)),
            }
            .bg(thumb_color)
            .opacity(opacity),
        )
        .into_any_element()
}

/// Installs the six scroll actions on the root.
///
/// `target` builds a [`ScrollTarget`] from the view. Even when focus is on a child (an input),
/// actions bubble, so one installation on the root is enough. A `Stateful<Div>` with an
/// `id` can be passed straight through.
pub fn on_scroll_actions<E, T>(
    element: E,
    cx: &mut Context<T>,
    target: impl Fn(&T) -> ScrollTarget + Clone + 'static,
) -> E
where
    E: gpui::InteractiveElement + 'static,
    T: 'static,
{
    let top_target = target.clone();
    let bottom_target = target.clone();
    on_scroll_actions_with_edges(
        element,
        cx,
        target,
        move |this, cx| top_target(this).to_top(cx),
        move |this, cx| bottom_target(this).to_bottom(cx),
    )
}

/// Like [`on_scroll_actions`], but Home/End run `to_top` / `to_bottom` instead of scrolling the
/// target (e.g. to move a selection to its edge).
pub fn on_scroll_actions_with_edges<E, T>(
    element: E,
    cx: &mut Context<T>,
    target: impl Fn(&T) -> ScrollTarget + Clone + 'static,
    to_top: impl Fn(&mut T, &mut Context<T>) + 'static,
    to_bottom: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> E
where
    E: gpui::InteractiveElement + 'static,
    T: 'static,
{
    let page_up = target.clone();
    let page_down = target.clone();
    let line_up = target.clone();
    let line_down = target;

    element
        .on_action(cx.listener(move |this, _: &ScrollPageUp, _window, cx| {
            page_up(this).page_up(cx);
            cx.notify();
        }))
        .on_action(cx.listener(move |this, _: &ScrollPageDown, _window, cx| {
            page_down(this).page_down(cx);
            cx.notify();
        }))
        .on_action(cx.listener(move |this, _: &ScrollLineUp, _window, cx| {
            line_up(this).line_up(cx);
            cx.notify();
        }))
        .on_action(cx.listener(move |this, _: &ScrollLineDown, _window, cx| {
            line_down(this).line_down(cx);
            cx.notify();
        }))
        .on_action(cx.listener(move |this, _: &ScrollToTop, _window, cx| {
            to_top(this, cx);
            cx.notify();
        }))
        .on_action(cx.listener(move |this, _: &ScrollToBottom, _window, cx| {
            to_bottom(this, cx);
            cx.notify();
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opaque right after showing, fully gone after 900ms (monotonic decrease in between).
    #[test]
    fn thumb_fades_out_after_the_fade_window() {
        let state = ScrollbarState::new();
        let start = Instant::now();
        {
            let mut inner = state.0.borrow_mut();
            inner.last_moved = Some(start);
        }
        assert_eq!(state.opacity(start), 1.0);
        assert_eq!(
            state.opacity(start + FADE.mul_f32(FULL_OPACITY_FRACTION)),
            1.0
        );
        let middle = state.opacity(start + FADE.mul_f32(0.8));
        assert!(middle > 0.0 && middle < 1.0, "{middle}");
        assert_eq!(state.opacity(start + FADE), 0.0);
        assert_eq!(state.opacity(start + FADE * 2), 0.0);
    }

    /// Hidden if it has never moved (no bar shown at startup).
    #[test]
    fn thumb_starts_hidden() {
        let state = ScrollbarState::new();
        assert_eq!(state.opacity(Instant::now()), 0.0);
    }

    /// Stays opaque mid-fade while hovering / dragging.
    #[test]
    fn hovering_or_dragging_keeps_the_thumb_visible() {
        let state = ScrollbarState::new();
        let start = Instant::now();
        {
            let mut inner = state.0.borrow_mut();
            inner.last_moved = Some(start - FADE * 2);
        }
        assert_eq!(state.opacity(start), 0.0);
        state.set_hovering(true);
        assert_eq!(state.opacity(start), 1.0);
        state.set_hovering(false);
        state.begin_drag(0.0, 0.0, 100.0);
        assert_eq!(state.opacity(start + FADE * 3), 1.0);
        state.end_drag();
    }

    /// Extracts the axis coordinate (used for track hit tests and dragging).
    #[test]
    fn axis_picks_its_own_coordinate() {
        let position = Point::new(px(30.), px(70.));
        assert_eq!(Axis::Vertical.coordinate(position), 70.0);
        assert_eq!(Axis::Horizontal.coordinate(position), 30.0);
        let bounds = Bounds::new(
            Point::new(px(5.), px(11.)),
            gpui::Size::new(px(12.), px(90.)),
        );
        assert_eq!(Axis::Vertical.track_start(&bounds), 11.0);
        assert_eq!(Axis::Horizontal.track_start(&bounds), 5.0);
    }

    /// Thumb-drag mapping: converts movement along the track into offset proportional to travel (clamped).
    /// Does not move on surfaces with no thumb (travel == 0).
    #[test]
    fn drag_maps_track_travel_onto_the_offset() {
        let state = ScrollbarState::new();
        // travel 80, max 400: moving 40px = scrolling 200px.
        state.begin_drag(100.0, 120.0, 80.0);
        assert_eq!(state.drag_to(140.0, 400.0), Some(320.0));
        // Pulling beyond the range still clamps at max.
        assert_eq!(state.drag_to(10_000.0, 400.0), Some(400.0));
        assert_eq!(state.drag_to(-10_000.0, 400.0), Some(0.0));
        state.end_drag();
        // Returns nothing after the drag ends.
        assert_eq!(state.drag_to(140.0, 400.0), None);
    }

    /// Delegate target: reads a snapshot, writes back a clamped value via apply.
    #[gpui::test]
    fn delegate_target_reads_snapshot_and_applies_clamped(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        let applied = Rc::new(Cell::new(None));
        let applied_writer = applied.clone();
        let target = ScrollTarget::Delegate(DelegateTarget::new(
            120.0,
            400.0,
            100.0,
            move |offset, _cx: &mut App| applied_writer.set(Some(offset)),
        ));
        assert_eq!(target.offset(), 120.0);
        assert_eq!(target.max_offset(), 400.0);
        assert_eq!(target.viewport_size(), 100.0);
        // Page move = 90% of the viewport.
        cx.update(|cx| target.page_down(cx));
        assert_eq!(applied.get(), Some(120.0 + 90.0));
        // Clamp: a move beyond max stops at max.
        cx.update(|cx| target.to_bottom(cx));
        assert_eq!(applied.get(), Some(400.0));
        cx.update(|cx| target.to_top(cx));
        assert_eq!(applied.get(), Some(0.0));
    }
}
