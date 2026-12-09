//! A minimal text window for isolation testing (uses the same gpui build as mycoder).
//! `cargo run -p mycoder --bin hello` should print "Hello world! and Japanese too" if gpui's text rendering is alive.

use gpui::{div, prelude::*, px, rgb, size, App, Bounds, WindowBounds, WindowOptions};
use gpui_platform::application;

struct Hello;

impl gpui::Render for Hello {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .bg(rgb(0x2e7d32))
            .justify_center()
            .items_center()
            .text_color(rgb(0xffffff))
            .text_xl()
            .child("Hello world! and Japanese too")
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(500.0), px(300.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Hello),
        )
        .detach();
        cx.activate(true);
    });
}
