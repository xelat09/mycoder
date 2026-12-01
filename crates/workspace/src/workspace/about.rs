//! about — the "About mycoder" modal.
//!
//! External website/GitHub links and the GitHub-based update checker were intentionally
//! removed: the modal shows only local information (icon, name, version, tagline, license).
//!
//! Offscreen QA: `MYCODER_ABOUT=1` opens it at startup (same pattern as `MYCODER_SETTINGS`).

use crate::workspace::*;
use gpui::img;

impl Workspace {
    /// Menu "About mycoder": open the modal (no network access).
    pub(crate) fn about_action(&mut self, _: &About, window: &mut Window, cx: &mut Context<Self>) {
        self.open_about(window, cx);
    }

    fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.about = Some(focus);
        cx.notify();
    }

    fn close_about(&mut self, cx: &mut Context<Self>) {
        if self.overlays.about.take().is_some() {
            cx.notify();
        }
    }

    fn on_about_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_about(cx);
        }
    }

    /// Render the About modal while it is open (same shell as shortcut_sheet: dimmed
    /// backdrop, close on background click / Escape, clicks inside the panel do not leak).
    pub(crate) fn render_about_modal(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let focus = self.overlays.about.as_ref()?;
        let theme = self.theme.clone();

        let panel = div()
            .w(px(330.))
            .flex()
            .flex_col()
            .items_center()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .rounded(px(14.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(10.),
                gpui::hsla(0., 0., 0., 0.45),
            )
            .blur_radius(px(28.))])
            .px(px(24.))
            .pt(px(26.))
            .pb(px(16.))
            .track_focus(focus)
            .on_key_down(cx.listener(Self::on_about_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.stop_propagation()),
            )
            .child(img("icon/mycoder.png").size(px(96.)))
            .child(
                div()
                    .pt(px(8.))
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child("mycoder"),
            )
            .child(
                div()
                    .pt(px(1.))
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(format!(
                        "v{}",
                        env!("CARGO_PKG_VERSION")
                    ))),
            )
            .child(
                div()
                    .pt(px(6.))
                    .max_w_full()
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .text_center()
                    .child(SharedString::from(i18n::t!("about.tagline"))),
            )
            .child(
                div()
                    .pt(px(6.))
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("about.copyright"))),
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
                .bg(gpui::hsla(0., 0., 0., 0.35))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_about(cx)),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}
