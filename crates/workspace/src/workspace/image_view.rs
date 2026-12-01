//! image_view — Tab display of image files (image side of FEATURES §2 "Markdown/Image Preview").
//!
//! Second concrete type of Pane/Item polymorphism (ARCHITECTURE §3). Store the byte string as `gpui::Image`
//! Since it is drawn with `img()` (decoding is done asynchronously by the gpui asset system), both local and remote
//! Files read from Host can also be displayed using the same route. Editing, saving, and LSP are not involved at all.
//!
//! Colors are focused on identification (UI-SPEC): background is only bg1, caption is fg2, no decorations are added.

use crate::workspace::*;
use gpui::{img, ObjectFit};

/// Is the extension to be displayed as a tab as an image (format that gpui can decode = image crate + resvg)?
pub(crate) fn is_image_path(path: &Path) -> bool {
    image_format_for(path).is_some()
}

/// Extension → gpui [`gpui::ImageFormat`]. Unsupported extensions are None (to an existing route that opens as text).
fn image_format_for(path: &Path) -> Option<gpui::ImageFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => gpui::ImageFormat::Png,
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "gif" => gpui::ImageFormat::Gif,
        "webp" => gpui::ImageFormat::Webp,
        "bmp" => gpui::ImageFormat::Bmp,
        "ico" => gpui::ImageFormat::Ico,
        "tif" | "tiff" => gpui::ImageFormat::Tiff,
        "svg" => gpui::ImageFormat::Svg,
        _ => return None,
    })
}

/// Human representation of the number of bytes (also used for captions and toasts for exchange).
pub(crate) fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) struct ImageView {
    image: Arc<gpui::Image>,
    /// Dimensions that read only the header (svg/None if unreadable → caption is size only).
    dimensions: Option<(u32, u32)>,
    byte_len: usize,
    theme: Theme,
    focus_handle: FocusHandle,
}

impl ImageView {
    pub(crate) fn new(path: &Path, bytes: Vec<u8>, theme: Theme, cx: &mut Context<Self>) -> Self {
        // Since it comes in with is_image_path, it is always Some, but defensively set Png as the default.
        let format = image_format_for(path).unwrap_or(gpui::ImageFormat::Png);
        let (dimensions, byte_len) = Self::probe(format, &bytes);
        Self {
            image: Arc::new(gpui::Image::from_bytes(format, bytes)),
            dimensions,
            byte_len,
            theme,
            focus_handle: cx.focus_handle(),
        }
    }

    /// Read dimensions from header (do not fully decode). None since svg has no raster dimensions.
    fn probe(format: gpui::ImageFormat, bytes: &[u8]) -> (Option<(u32, u32)>, usize) {
        let dimensions = if format == gpui::ImageFormat::Svg {
            None
        } else {
            image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok())
        };
        (dimensions, bytes.len())
    }

    /// Content on disk has changed (via watcher). If you replace the byte string, the id of gpui::Image
    /// (= hash of the byte string) changes and the asset cache rereads it as a new texture.
    pub(crate) fn set_bytes(&mut self, path: &Path, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let format = image_format_for(path).unwrap_or(gpui::ImageFormat::Png);
        let (dimensions, byte_len) = Self::probe(format, &bytes);
        self.image = Arc::new(gpui::Image::from_bytes(format, bytes));
        self.dimensions = dimensions;
        self.byte_len = byte_len;
        cx.notify();
    }

    pub(crate) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }
}

impl Focusable for ImageView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ImageView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let caption: SharedString = match self.dimensions {
            Some((width, height)) => {
                format!("{width} × {height} | {}", human_size(self.byte_len)).into()
            }
            None => human_size(self.byte_len).into(),
        };
        let fallback_color = theme.fg2;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(16.))
                    .child(
                        // Size not specified = actual size (maintaining aspect) to fit in the pane at max. It will not be expanded.
                        img(self.image.clone())
                            .max_w_full()
                            .max_h_full()
                            .object_fit(ObjectFit::ScaleDown)
                            .with_fallback(move || {
                                div()
                                    .text_color(fallback_color)
                                    .text_size(px(12.))
                                    .child(i18n::t!("image.load_failed"))
                                    .into_any_element()
                            }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .pb(px(8.))
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(caption),
            )
    }
}
