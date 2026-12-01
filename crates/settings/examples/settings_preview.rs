//! Dev sample that renders the settings home in real GPUI to a PNG (for visually verifying UI changes).
//!
//! Captures the **entire screen** so you can eyeball layout, colors and text when adding a section (MCP servers, etc.).
//! **Does not read the real user settings** (pass a settings.json for capture via `MYCODER_SETTINGS_PREVIEW_JSON`;
//! if unset, the built-in default = first-run onboarding screen is used). The MCP server list alone
//! shows **this machine's real discovery results** (it reads `~/.codex/config.toml`, etc.).
//!
//! Known limitation: this offscreen path **does not rasterize text** (only frames, colors and layout are captured).
//! Check the wording visually in the real app.
//!
//! ```sh
//! MYCODER_SETTINGS_PREVIEW_PNG=/tmp/settings.png \
//!   MYCODER_SETTINGS_PREVIEW_JSON=/tmp/preview-settings.json \
//!   cargo run -p settings --features settings-preview,gpui_platform/runtime_shaders \
//!     --example settings_preview
//! ```
use gpui::{prelude::*, *};

fn main() {
    let output =
        std::env::var("MYCODER_SETTINGS_PREVIEW_PNG").expect("Path of the output PNG (env var)");
    // The screen is tall, so open it at a height where the main sections fit even by default.
    let height: f32 = std::env::var("MYCODER_SETTINGS_PREVIEW_HEIGHT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1400.);
    gpui_platform::application().run(move |cx| {
        cx.text_system()
            .add_fonts(vec![
                std::borrow::Cow::Borrowed(include_bytes!(
                    "../../../assets/fonts/IBMPlexSansJP-Regular.ttf"
                )),
                std::borrow::Cow::Borrowed(include_bytes!(
                    "../../../assets/fonts/IBMPlexSansJP-SemiBold.ttf"
                )),
            ])
            .expect("preview fonts");
        let user_path = std::env::var("MYCODER_SETTINGS_PREVIEW_JSON")
            .ok()
            .map(std::path::PathBuf::from);
        settings::init(user_path, None, cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(760.), px(height)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        settings::SettingsView::new(
                            theme_core::Theme::dark(),
                            rgb(0x61afef).into(),
                            cx,
                        )
                    })
                },
            )
            .expect("preview window");
        cx.activate(true);
        cx.spawn(async move |cx| {
            // Right after startup it says "Checking…", so wait for CLI discovery and MCP loading to settle before capturing.
            cx.background_executor()
                .timer(std::time::Duration::from_secs(4))
                .await;
            cx.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window
                            .render_to_image()
                            .expect("render")
                            .save(&output)
                            .expect("save")
                    })
                    .expect("window");
                cx.quit();
            });
        })
        .detach();
    });
}
