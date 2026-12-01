//! pdf_view — tab display for PDF files (the PDF side of FEATURES §2 "Markdown/image preview").
//!
//! The third concrete type of Pane/Item polymorphism (ARCHITECTURE §3). **No custom PDF renderer is bundled** —
//! pass `file://` to the OS viewer (macOS = PDFKit inside WKWebView / Windows = WebView2's PDF viewer)
//! and let it render. On the mycoder side we only hold the tab shell and the focus sink.
//!
//! WebView is used because `crates/webview_view` already has a layer for "placing a native child view into a GPUI rect
//! and destroying it while hidden to return memory" for HTML previews. PDF is the second
//! user of that layer, and needs no new code beyond extension detection and the shell (bundling pdfium would hurt the idle memory budget and
//! distribution size, so we don't).
//!
//! Limitations (intentionally unsupported; show a fallback card instead of failing silently):
//! - Linux: `webview_view::is_supported()` is false (decision not to pull in WebKitGTK, see DECISIONS)
//!
//! Colors are consolidated for identification (UI-SPEC): the shell uses bg1, fallback text uses only fg2.

use crate::workspace::*;
use webview_view::WebViewView;

/// Whether the extension should be shown as a PDF tab. If unsupported, `None` = fall through to the existing path that opens it as text.
pub(crate) fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// A PDF tab. Just a shell holding one [`WebViewView`] with the OS viewer loaded.
/// No involvement in editing, saving, LSP, or hot exit (same as an image tab).
pub(crate) struct PdfView {
    path: PathBuf,
    /// The OS viewer instance. `None` in environments where it cannot be loaded (Linux), showing a fallback instead.
    viewer: Option<Entity<WebViewView>>,
    theme: Theme,
    focus_handle: FocusHandle,
}

impl PdfView {
    pub(crate) fn new(path: &Path, theme: Theme, cx: &mut Context<Self>) -> Self {
        let viewer = webview_view::is_supported().then(|| {
            let source = path.to_path_buf();
            let viewer_theme = theme.clone();
            cx.new(move |_| WebViewView::local_file(source, viewer_theme))
        });
        Self {
            path: path.to_path_buf(),
            viewer,
            theme,
            focus_handle: cx.focus_handle(),
        }
    }

    pub(crate) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_theme(theme));
        }
    }

    /// Sync visibility in the parent layout to the native child view (same discipline as HTML preview).
    /// The OS child view survives removal from the GPUI render tree, so **always pass false when the tab is hidden**.
    pub(crate) fn set_surface_active(&mut self, active: bool, focus: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| viewer.set_active(active, focus, cx));
        }
    }

    /// Give OS keyboard focus to the PDF viewer / return it to GPUI (without changing visibility).
    /// Forgetting to return it leaves the hidden WebView absorbing key input and IME (see the webview_view module notes).
    pub(crate) fn set_key_focus(&mut self, owns: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_key_focus(owns));
        }
    }

    /// Relay the `html_preview_evict_minutes` setting (`0` = do not evict automatically).
    /// The eviction valve for hidden WebViews is shared with HTML previews = PDF does not get its own budget.
    pub(crate) fn set_evict_minutes(&mut self, minutes: u64, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_evict_minutes(minutes));
        }
    }

    /// Reload when the PDF on disk is replaced (from `project_watcher`).
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.reload());
        }
    }

    /// Whether the tab can host a native WebView (used to decide whether to sync visibility).
    pub(crate) fn has_native_viewer(&self) -> bool {
        self.viewer.is_some()
    }
}

impl Focusable for PdfView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PdfView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let container = div()
            .track_focus(&self.focus_handle(cx))
            .size_full()
            .bg(self.theme.bg1);
        let Some(viewer) = self.viewer.clone() else {
            // On Linux (WebView unsupported).
            // Always show the reason it cannot be opened and an alternative (the default app).
            return container
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_color(self.theme.fg2)
                .child(SharedString::from(i18n::t!("pdf.unsupported")))
                .child(
                    div()
                        .text_size(px(11.))
                        .child(SharedString::from(i18n::t!("pdf.unsupported_hint"))),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .child(self.path.to_string_lossy().to_string()),
                );
        };
        container.child(viewer.cached(StyleRefinement::default().size_full()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_extension_is_matched_case_insensitively() {
        assert!(is_pdf_path(Path::new("/tmp/a.pdf")));
        assert!(is_pdf_path(Path::new("/tmp/A.PDF")));
        assert!(!is_pdf_path(Path::new("/tmp/a.pdfx")));
        assert!(!is_pdf_path(Path::new("/tmp/pdf")));
        assert!(!is_pdf_path(Path::new("/tmp/a.md")));
    }
}
