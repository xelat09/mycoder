//! Waiting for confirmation (UI-SPEC §8): Surfaces, lines, and movements that show the thread status to others, and how to count the number of threads.
//!
//! Since the shape of the status dot will not be remembered, I will show it to you using the surfaces, lines, and movements of tabs and rows. In order of strength
//! Waiting for you > Unconfirmed > Generating > Confirmed (does not add anything). There are only two color exceptions: `err`.
//! Only for you, the lighter side of the thread color is used only for unconfirmed tabs (UI-SPEC §1.3).
//!
//! Use the same tab, thread list, and Fleet Task line. Parent is `.relative().overflow_hidden()`.
//!
//! **Do not place anything that is constantly moving here. ** `with_animation` requests the parent View to redraw, the parent is the AgentPanel
//! (Thread body) and Workspace, so the repeated movement uses the CPU and GPU while it is stopped.
//! Even if it is divided into another Entity, the ancestor will become dirty (`Window::mark_view_dirty`), so it cannot be avoided.
//! Moves only once at the moment of completion, and does not request redrawing once finished.

use std::ops::AddAssign;
use std::time::Duration;

use gpui::{
    div, px, relative, Animation, AnimationExt, AnyElement, ElementId, Hsla, IntoElement,
    SharedString, Styled,
};

use crate::{Theme, ThreadActivity};

/// Length of light that flows only once at the moment of completion.
pub(crate) const FINISH_FLASH: Duration = Duration::from_millis(1100);
/// Upper limit on completion light frame rate (reduces number of parent redraws).
const FLASH_MAX_FPS: f32 = 15.0;

/// Number of things the person should see next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttentionCounts {
    /// Waiting for you (stopped with approval/question. Doesn't disappear even if you look at it).
    pub waiting: usize,
    /// Unconfirmed (not seen yet after turn ends).
    pub unread: usize,
    /// Generating.
    pub working: usize,
}

impl AttentionCounts {
    /// Add the state of 1 thread.
    pub fn add_activity(&mut self, activity: ThreadActivity) {
        match activity {
            ThreadActivity::Blocked => self.waiting += 1,
            ThreadActivity::Done { .. } => self.unread += 1,
            ThreadActivity::Working => self.working += 1,
            ThreadActivity::Idle => {}
        }
    }

    /// Number of items waiting for confirmation (waiting for you + unconfirmed).
    pub fn to_check(self) -> usize {
        self.waiting + self.unread
    }
}

impl AddAssign for AttentionCounts {
    fn add_assign(&mut self, other: Self) {
        self.waiting += other.waiting;
        self.unread += other.unread;
        self.working += other.working;
    }
}

/// Edge to place the state line. Tabs are on the top, list rows are on the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateEdge {
    Top,
    Left,
}

/// Is the name in bold (unconfirmed as I'm waiting for you)?
pub fn wants_attention(activity: ThreadActivity) -> bool {
    matches!(
        activity,
        ThreadActivity::Blocked | ThreadActivity::Done { .. }
    )
}

/// State planes and lines placed below tabs and rows. If `animate` is true, light will flow only once at the moment of completion (if the window is not in front)
/// Time and reduce motion do not flow). `id` should be unique for each tab or row.
pub fn thread_state_layers(
    id: impl Into<SharedString>,
    theme: &Theme,
    color: Hsla,
    activity: ThreadActivity,
    just_finished: bool,
    edge: StateEdge,
    animate: bool,
) -> Vec<AnyElement> {
    let id: SharedString = id.into();
    let mut layers = Vec::new();
    match activity {
        ThreadActivity::Blocked => {
            layers.push(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.err.alpha(0.17))
                    .into_any_element(),
            );
            layers.push(edge_line(edge, theme.err));
        }
        ThreadActivity::Done { .. } => {
            layers.push(
                div()
                    .absolute()
                    .inset_0()
                    .bg(match edge {
                        StateEdge::Top => color.alpha(0.15),
                        // Make the list rows achromatic so that they do not conflict with the project color of the frame.
                        StateEdge::Left => theme.fg0.alpha(0.08),
                    })
                    .into_any_element(),
            );
            layers.push(edge_line(edge, color));
            if just_finished && animate {
                layers.push(finish_flash(&id, color));
            }
        }
        // The state dot spinner indicates that it is being generated. I don't add any surfaces or lines.
        ThreadActivity::Working | ThreadActivity::Idle => {}
    }
    layers
}

fn element_id(id: &SharedString, layer: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{id}-{layer}")))
}

fn edge_line(edge: StateEdge, color: Hsla) -> AnyElement {
    let line = div().absolute().top_0().left_0().bg(color);
    match edge {
        StateEdge::Top => line.right_0().h(px(2.)).into_any_element(),
        StateEdge::Left => line.bottom_0().w(px(3.)).into_any_element(),
    }
}

/// Send thread-colored light from left to right once at the moment of completion. It will not be redrawn after that.
fn finish_flash(id: &SharedString, color: Hsla) -> AnyElement {
    const WIDTH: f32 = 0.5;
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(relative(WIDTH))
        .bg(color.alpha(0.32))
        .with_animation(
            element_id(id, "flash"),
            Animation::new(FINISH_FLASH).with_max_fps(FLASH_MAX_FPS),
            |element, delta| {
                element
                    .left(relative(delta * (1.0 + WIDTH) - WIDTH))
                    .opacity(1.0 - delta)
            },
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{prelude::*, Context, Window};
    use std::cell::Cell;
    use std::rc::Rc;

    /// Count the number of drawings using the parent View (AgentPanel or Workspace in real life).
    struct CountingParent {
        renders: Rc<Cell<usize>>,
        activity: ThreadActivity,
        just_finished: bool,
    }

    impl Render for CountingParent {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div().relative().size_full().children(thread_state_layers(
                "probe",
                &Theme::dark(),
                gpui::hsla(0.5, 0.5, 0.5, 1.0),
                self.activity,
                self.just_finished,
                StateEdge::Top,
                true,
            ))
        }
    }

    fn renders_while_idle(
        cx: &mut gpui::TestAppContext,
        activity: ThreadActivity,
        just_finished: bool,
    ) -> usize {
        let renders = Rc::new(Cell::new(0));
        let counter = renders.clone();
        let (_view, vcx) = cx.add_window_view(move |_window, _cx| CountingParent {
            renders: counter,
            activity,
            just_finished,
        });
        vcx.run_until_parked();
        let before = renders.get();
        for _ in 0..50 {
            vcx.executor().advance_clock(Duration::from_millis(100));
            vcx.run_until_parked();
        }
        renders.get() - before
    }

    /// Don't keep redrawing the parent in the state display. The parent contains the thread body, so if you request a redraw here
    /// Use CPU and GPU while waiting for approval (UI-SPEC §8).
    #[gpui::test]
    fn waiting_and_working_never_redraw_the_parent(cx: &mut gpui::TestAppContext) {
        assert_eq!(
            renders_while_idle(cx, ThreadActivity::Blocked, false),
            0,
            "\u{3042}\u{306a}\u{305f}\u{5f85}\u{3061}\u{304c}\u{89aa}\u{3092}\u{63cf}\u{304d}\u{76f4}\u{3057}\u{3066}\u{3044}\u{308b}"
        );
    }

    #[gpui::test]
    fn working_never_redraws_the_parent(cx: &mut gpui::TestAppContext) {
        assert_eq!(
            renders_while_idle(cx, ThreadActivity::Working, false),
            0,
            "\u{751f}\u{6210}\u{4e2d}\u{306e}\u{7dda}\u{304c}\u{89aa}\u{3092}\u{63cf}\u{304d}\u{76f4}\u{3057}\u{3066}\u{3044}\u{308b}"
        );
    }

    #[gpui::test]
    fn unread_does_not_redraw_the_parent(cx: &mut gpui::TestAppContext) {
        assert_eq!(
            renders_while_idle(cx, ThreadActivity::Done { interrupted: false }, false),
            0
        );
    }

    /// The light of completion finishes once and does not redraw the parent after that. light is gpui fake clock
    /// (proceeds only with timer + notify, `advance_clock`), so actually chop it and check the end.
    #[gpui::test]
    fn the_finish_flash_stops_redrawing_when_it_ends(cx: &mut gpui::TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let counter = renders.clone();
        let (_view, vcx) = cx.add_window_view(move |_window, _cx| CountingParent {
            renders: counter,
            activity: ThreadActivity::Done { interrupted: false },
            just_finished: true,
        });
        let tick = |vcx: &mut gpui::VisualTestContext| {
            vcx.executor().advance_clock(Duration::from_millis(100));
            vcx.run_until_parked();
        };
        vcx.run_until_parked();
        // Advance the fake clock until the light ends (be sure to exceed FINISH_FLASH). The drawing
        // Where the light stops for 3 ticks in a row = the end of the light.
        let mut stable = 0;
        let mut after_flash = renders.get();
        while stable < 3 {
            tick(vcx);
            let now = renders.get();
            if now == after_flash {
                stable += 1;
            } else {
                stable = 0;
            }
            after_flash = now;
        }
        for _ in 0..30 {
            tick(vcx);
        }
        assert_eq!(
            renders.get(),
            after_flash,
            "I won't redraw it when the light ends."
        );
    }
}
