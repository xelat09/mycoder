//! Development headless screenshot capture (`--features screenshot`).

use gpui::App;
use workspace::Workspace;

/// Development headless screenshot: with `MYCODER_SCREENSHOT=<path>`, after a few frames, render_to_image →
/// save PNG → exit. Only with `--features screenshot` (render_to_image requires test-support).
/// This offscreen path also captures glyphs (text) via font-kit.
/// Burst mode: with `MYCODER_SCREENSHOT_FRAMES=<n>` + `MYCODER_SCREENSHOT_INTERVAL_MS=<ms>` (default 500),
/// save n frames at even intervals from one launch (`shot.png` → `shot-000.png`, `shot-001.png`, …).
/// Used to capture material for GIFs of ACP streaming or mascot animation.
#[cfg(feature = "screenshot")]
pub(super) fn maybe_capture_screenshot(window: gpui::WindowHandle<Workspace>, cx: &mut App) {
    use std::path::Path;
    use std::time::{Duration, Instant};
    let Ok(screenshot_path) = std::env::var("MYCODER_SCREENSHOT") else {
        return;
    };
    cx.spawn(async move |cx| {
        // Default 600ms. For ACP probe verification, extend it with MYCODER_SCREENSHOT_DELAY_MS until responses arrive.
        let delay_ms = std::env::var("MYCODER_SCREENSHOT_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(600);
        let frames = std::env::var("MYCODER_SCREENSHOT_FRAMES")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|count| *count >= 1)
            .unwrap_or(1);
        let interval_ms = std::env::var("MYCODER_SCREENSHOT_INTERVAL_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(500);
        cx.background_executor()
            .timer(Duration::from_millis(delay_ms))
            .await;
        let capture_started = Instant::now();
        for frame in 0..frames {
            if frame > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(interval_ms))
                    .await;
            }
            // In burst mode, insert a number as in `shot.png` → `shot-007.png`.
            let frame_path = if frames == 1 {
                screenshot_path.clone()
            } else {
                let path = Path::new(&screenshot_path);
                let stem = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("shot");
                let parent = path.parent().unwrap_or_else(|| Path::new("."));
                parent
                    .join(format!("{stem}-{frame:03}.png"))
                    .to_string_lossy()
                    .into_owned()
            };
            let captured =
                cx.update(|cx| window.update(cx, |_root, window, _cx| window.render_to_image()));
            match captured {
                Ok(Ok(image)) => match image.save(&frame_path) {
                    // Elapsed ms is used when reassembling a burst into a video (real-time timestamps).
                    Ok(()) => eprintln!(
                        "screenshot saved: {frame_path} @{}ms",
                        capture_started.elapsed().as_millis()
                    ),
                    Err(error) => eprintln!("failed to save PNG: {error}"),
                },
                Ok(Err(error)) => eprintln!("render_to_image failed: {error:?}"),
                Err(error) => eprintln!("window update failed: {error:?}"),
            }
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(not(feature = "screenshot"))]
pub(super) fn maybe_capture_screenshot(_window: gpui::WindowHandle<Workspace>, _cx: &mut App) {}
