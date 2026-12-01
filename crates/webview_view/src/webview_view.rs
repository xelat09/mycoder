//! HTML / Web as a GPUI view. **This build is Linux-only (Wayland / X11) and does not bundle a
//! WebView engine** (pulling in WebKitGTK / GTK would sacrifice lightness.
//! We may evaluate WebKitGTK in the future). [`is_supported`] is always `false`; [`WebViewView`] remembers the URL and state
//! (title, loading, errors) and renders a one-line message explaining that display is unavailable in this environment.
//! It creates no native child view, so it never steals OS keyboard focus.
//!
//! Three entry points: local HTML ([`WebViewView::local_file`], `file://`), sandboxed agent-written HTML
//! (an artifact; [`WebViewView::sandboxed`], [`sandbox`]), and a Web tab viewing a dev server
//! ([`WebViewView::localhost`], [`localhost`]). Plain HTML files are also shown in the same Web tab
//! via [`static_server`]'s built-in serving. Navigation boundaries and IPC availability are per-entry-point rules and never mixed
//! (artifacts have no IPC; Web tab top-level navigation stays on localhost). The decision logic ([`sandbox`],
//! [`localhost`], [`static_server`], [`design`]) is OS-independent, so it works in this environment too
//! (Web tab URL boundaries, checking Design Mode messages). Actual display is the job of an environment with a WebView;
//! the state shape is aligned with that environment.

pub mod design;
pub mod localhost;
pub mod sandbox;
pub mod static_server;

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::{canvas, div, prelude::*, px, App, Context, EventEmitter, IntoElement, Task, Window};
use std::path::{Path, PathBuf};
use std::time::Duration;
use theme_core::Theme;

/// Notifications sent from a Web tab's ([`WebViewView::localhost`]) WebView to the GPUI side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebViewEvent {
    /// Top-level document loading started (`finished = false`) / finished. `url` is what the WebView is currently viewing.
    PageLoad { url: String, finished: bool },
    /// The document title changed (an empty string is reported as-is).
    TitleChanged(String),
    /// IPC from the page (`window.ipc.postMessage`). **The contents are not validated** —
    /// the receiver must verify sender, state, nonce, shape and size before using it ([`design::accept_message`]).
    /// `sender` is the sending document's URL (the iframe's URL if it came from an embedded iframe).
    /// Only Web tabs with IPC enabled ([`WebViewView::enable_ipc`]) emit this. In this environment there is no WebView,
    /// so it is never emitted.
    Message { sender: String, body: String },
}

/// Relay that passes notifications queued by page-side processing (main thread, `'static`) to a GPUI Entity.
/// This environment does not bundle a WebView, so there is no producer (a listener for a future WebKitGTK evaluation).
#[allow(dead_code)]
enum NativeEvent {
    PageLoad {
        url: String,
        finished: bool,
    },
    Title(String),
    /// Top-level load failure (only queued by the navigation delegate in an environment with a WebView).
    LoadFailed(String),
    Message {
        sender: String,
        body: String,
    },
    /// Signal to sync Web Inspector open/close state and the WebView frame with the OS side (only queued where a WebView exists).
    SyncDevtools,
}

/// Queued notifications and the receiver that feeds them into the Entity. The receiver calls `on_native_event` in the next effect
/// = never touch GPUI reentrantly from inside a notification. Prepared at creation for Web tabs.
struct NativeEvents {
    sender: mpsc::UnboundedSender<NativeEvent>,
    _pump: Task<()>,
}

/// Web Inspector (DevTools) open/close state (the `</>` indicator). Since this environment bundles no WebView,
/// it is always closed ([`WebViewView::open_devtools`] does nothing). A listener for a future WebKitGTK evaluation.
#[derive(Default)]
struct Devtools {
    /// Open (opening was requested). Always `false` in this environment.
    open: bool,
}

/// Whether mycoder can close Web Inspector (i.e. `</>` can be an open/close toggle).
/// This environment bundles no WebView, so it is always `false` (there is no open/close at all).
pub const fn can_close_devtools() -> bool {
    false
}

/// State held only by Web tabs. With no WebView in this environment, these fields just remember values.
struct WebState {
    /// Page zoom (preserved across eviction → recreation where a WebView exists).
    zoom: f64,
    title: Option<String>,
    loading: bool,
    /// Top-level load failure (e.g. server not running). While this holds, hide the contents and show the reason.
    failed: Option<String>,
    /// Script run at the head of every document (top-level documents only). It can only be passed at creation, so remember it.
    /// In this environment there is nothing to run it on.
    #[allow(dead_code)]
    initialization_scripts: Vec<String>,
    /// Whether to receive page → mycoder IPC (can only be enabled at creation). Nothing to attach it to here.
    #[allow(dead_code)]
    ipc: bool,
}

/// Whether this build can provide a native WebView. The Linux-only build does not bundle a WebView engine,
/// so this is always `false`.
pub const fn is_supported() -> bool {
    false
}

/// Switch to disable native child-view creation (default OFF). This environment has no creation path at all, but
/// we keep this entry point so tests are wired the same way as in an environment with a WebView
/// (in the same style as `TerminalDock::ensure_active_test`).
static NATIVE_DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn disable_native_webviews_for_tests() {
    NATIVE_DISABLED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// One-shot receiver for a crop result (called on the main thread). In this environment
/// [`WebViewView::capture_element`] / [`WebViewView::capture_visible`] immediately return `Err`,
/// so this is never called (a listener for a future WebKitGTK evaluation).
pub type SnapshotDone = Box<dyn FnOnce(Result<Vec<u8>, String>)>;

/// GPUI view that displays a local HTML file. Since this environment bundles no WebView,
/// rendering falls back to a one-line "not supported here" message ([`is_supported`]).
pub struct WebViewView {
    path: PathBuf,
    url: Option<String>,
    theme: Theme,
    active: bool,
    focus_when_ready: bool,
    /// Last requested keyboard-focus owner (true = intended for this WebView).
    /// With no OS child view here, the record of the request is the only reality ([`Self::wants_key_focus`]).
    key_focus: bool,
    error: Option<String>,
    /// Time before an auto-eviction of a view left hidden (`None` = never; comes from the
    /// `html_preview_evict_minutes` setting). In an environment holding a native WebView this is a memory-budget
    /// safeguard: redisplay after eviction follows the same lazy-creation path as first display. Here,
    /// there is nothing to evict, but the same settings framework is used.
    evict_after: Option<Duration>,
    /// Serving root when showing sandboxed content ([`sandbox`]). `None` opens with `file://` as before.
    sandbox_root: Option<PathBuf>,
    /// State of a Web tab ([`Self::localhost`]). `None` means a file-viewing preview.
    web: Option<WebState>,
    /// Receiver for notifications from page-side processing (prepared at creation for Web tabs; no producer here).
    native_events: Option<NativeEvents>,
    /// Web Inspector open/close state (`</>` indicator). Always closed in this environment.
    devtools: Devtools,
    /// Eviction timer armed on hiding. Dropped on redisplay (set_active(true)) = cancelled.
    _evict_task: Option<Task<()>>,
}

impl EventEmitter<WebViewEvent> for WebViewView {}

impl WebViewView {
    pub fn local_file(path: impl Into<PathBuf>, theme: Theme) -> Self {
        let path = path.into();
        let (url, error) = match file_url(&path) {
            Ok(url) => (Some(url), None),
            Err(error) => (None, Some(error)),
        };
        Self::with_source(path, url, error, theme)
    }

    fn with_source(
        path: PathBuf,
        url: Option<String>,
        error: Option<String>,
        theme: Theme,
    ) -> Self {
        Self {
            path,
            url,
            theme,
            active: false,
            focus_when_ready: false,
            key_focus: false,
            error,
            evict_after: default_evict_after(),
            sandbox_root: None,
            web: None,
            native_events: None,
            devtools: Devtools::default(),
            _evict_task: None,
        }
    }

    /// **Web tab** for viewing a dev server ([`localhost`]). Only loopback http(s) can be loaded;
    /// top-level navigation away from it and new windows are cancelled and handed to the default browser.
    /// An out-of-scope `url` shows an error (never silently redirected). In this environment,
    /// no actual loading occurs; only URL boundaries and state fields work.
    pub fn localhost(url: &str, theme: Theme, cx: &mut Context<Self>) -> Self {
        let normalized = localhost::normalize(url);
        let error = normalized
            .is_none()
            .then(|| i18n::t!("webview.outside_localhost").to_string());
        let mut view = Self::with_source(PathBuf::from(url), normalized, error, theme);
        // Receivers for loading, title and IPC notifications are prepared at creation (in an environment with a WebView,
        // the WebView is created on first render; here, only the receivers are prepared).
        view.native_events(cx);
        view.web = Some(WebState {
            zoom: 1.0,
            title: None,
            loading: false,
            failed: None,
            initialization_scripts: Vec::new(),
            ipc: false,
        });
        view
    }

    /// Producer queue for page-side processing (created here if absent). No producer in this environment.
    fn native_events(&mut self, cx: &mut Context<Self>) -> mpsc::UnboundedSender<NativeEvent> {
        if let Some(events) = &self.native_events {
            return events.sender.clone();
        }
        let (sender, mut receiver) = mpsc::unbounded::<NativeEvent>();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(event) = receiver.next().await {
                if this
                    .update(cx, |view, cx| view.on_native_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.native_events = Some(NativeEvents {
            sender: sender.clone(),
            _pump: pump,
        });
        sender
    }

    /// Adds a script to run at the head of every Web tab document (top-level documents only). Where a WebView exists,
    /// it can only be passed at creation, so call before display (before lazy creation). It is ignored for file previews
    /// and artifacts (calling it there does nothing). Here it only remembers the value.
    pub fn add_initialization_script(&mut self, script: impl Into<String>) {
        if let Some(web) = self.web.as_mut() {
            web.initialization_scripts.push(script.into());
        }
    }

    /// Receives page → mycoder IPC in a Web tab ([`WebViewEvent::Message`]). Where a WebView exists,
    /// it can only be enabled at creation, so call before display. Only **Web tabs** have this; file previews and
    /// artifacts do not (calling it is ignored; artifacts remain IPC-free as noted in `sandbox`).
    /// Here it only remembers the value.
    pub fn enable_ipc(&mut self) {
        if let Some(web) = self.web.as_mut() {
            web.ipc = true;
        }
    }

    pub fn is_web(&self) -> bool {
        self.web.is_some()
    }

    /// URL the Web tab is currently viewing (top-level document; follows each load).
    pub fn current_url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Web tab document title (`None` if empty).
    pub fn page_title(&self) -> Option<&str> {
        self.web.as_ref().and_then(|web| web.title.as_deref())
    }

    pub fn is_loading(&self) -> bool {
        self.web.as_ref().is_some_and(|web| web.loading)
    }

    /// Description of a top-level load failure (`None` if there was none).
    pub fn load_failure(&self) -> Option<&str> {
        self.web.as_ref().and_then(|web| web.failed.as_deref())
    }

    pub fn zoom(&self) -> f64 {
        self.web.as_ref().map_or(1.0, |web| web.zoom)
    }

    /// Changes the page zoom (takes effect at creation where a WebView exists; only recorded here).
    pub fn set_zoom(&mut self, zoom: f64) {
        let Some(web) = self.web.as_mut() else {
            return;
        };
        web.zoom = zoom;
    }

    pub fn can_go_back(&self) -> bool {
        false
    }

    pub fn can_go_forward(&self) -> bool {
        false
    }

    /// Navigates back in history (an entry point for WebView environments; no-op here).
    pub fn go_back(&mut self) {}

    /// Navigates forward in history (an entry point for WebView environments; no-op here).
    pub fn go_forward(&mut self) {}

    /// Whether Web Inspector is open (toolbar `</>` indicator). Always `false` here.
    pub fn is_devtools_open(&self) -> bool {
        self.devtools.open
    }

    /// Opens / closes Web Inspector (toolbar `</>`, palette). No-op here.
    pub fn toggle_devtools(&mut self, cx: &mut Context<Self>) {
        // Even right after closing via the Inspector window's close button (before the watcher reflects it), one click opens it.
        self.sync_devtools(cx);
        if self.devtools.open {
            self.close_devtools(cx);
        } else {
            self.open_devtools(cx);
        }
    }

    /// Opens Web Inspector. Does nothing because there is no way to close it (= no open/close at all) ([`can_close_devtools`]).
    pub fn open_devtools(&mut self, cx: &mut Context<Self>) {
        if !can_close_devtools() {
            return;
        }
        if self.devtools.open {
            return;
        }
        self.devtools.open = true;
        cx.notify();
    }

    /// Closes Web Inspector (`</>`, Esc, palette, closing the Web tab / switching tabs, starting Design).
    /// Does nothing if it is not open (no notification even when called on every render). Always closed here.
    pub fn close_devtools(&mut self, cx: &mut Context<Self>) {
        if !self.devtools.open {
            return;
        }
        self.devtools.open = false;
        cx.notify();
    }

    /// Entry point that mirrors OS-side events into state. With no bundled WebView here,
    /// there is nothing to sync open/close with (always `false` = do not keep watching).
    fn sync_devtools(&mut self, _cx: &mut Context<Self>) -> bool {
        false
    }

    /// Whether the page (inside the WebView) holds OS keyboard focus. This environment bundles no WebView,
    /// so it is always `false` (Esc is entirely GPUI's).
    pub fn page_has_key_focus(&self) -> bool {
        false
    }

    /// Runs a script in the page (result discarded). Without a WebView here, this is
    /// always `false`.
    pub fn evaluate_script(&self, _script: &str) -> bool {
        false
    }

    /// Design Mode: crops a viewport-based CSS-pixel rectangle (`rect`) and returns a PNG.
    /// `done` is called once on the main thread when the capture finishes. With no WebView here,
    /// it immediately returns `Err` (and `done` is not called).
    pub fn capture_element(
        &self,
        _rect: &design::Rect,
        _viewport_css_width: f64,
        _done: SnapshotDone,
    ) -> Result<(), String> {
        Err("web views are not supported here".to_string())
    }

    /// Dev-only: captures the entire visible area (to see hover frames over the page when verifying Design).
    /// No WebView is bundled here, so it immediately returns `Err`.
    #[cfg(debug_assertions)]
    pub fn capture_visible(&self, _done: SnapshotDone) -> Result<(), String> {
        Err("web views are not supported here".to_string())
    }

    /// Runs a script in the page and passes the result (a JSON string) to `callback`.
    /// `callback` runs on the main thread. Without a WebView here, this is always `false` (never called).
    pub fn evaluate_script_with_callback(
        &self,
        _script: &str,
        _callback: impl Fn(String) + Send + 'static,
    ) -> bool {
        false
    }

    /// Applies a notification received from page-side processing to the state and forwards it to subscribers. Here there is no
    /// producer, so it is never called.
    fn on_native_event(&mut self, event: NativeEvent, cx: &mut Context<Self>) {
        // Inspector signals are not limited to Web tabs (HTML previews, artifacts and PDFs can also open it via right-click).
        if matches!(event, NativeEvent::SyncDevtools) {
            self.sync_devtools(cx);
            return;
        }
        let Some(web) = self.web.as_mut() else {
            return;
        };
        match event {
            // Handled above.
            NativeEvent::SyncDevtools => return,
            NativeEvent::PageLoad { url, finished } => {
                web.loading = !finished;
                if !finished {
                    web.failed = None;
                }
                // On recreation (after the 15-minute eviction), return to the last localhost page viewed.
                if localhost::is_allowed(&url) {
                    self.url = Some(url.clone());
                }
                cx.emit(WebViewEvent::PageLoad { url, finished });
            }
            NativeEvent::Title(title) => {
                web.title = (!title.trim().is_empty()).then(|| title.clone());
                cx.emit(WebViewEvent::TitleChanged(title));
            }
            NativeEvent::LoadFailed(description) => {
                web.loading = false;
                web.failed = Some(description);
                self.set_key_focus(false);
            }
            NativeEvent::Message { sender, body } => {
                cx.emit(WebViewEvent::Message { sender, body })
            }
        }
        cx.notify();
    }

    /// Shows agent-generated HTML **sandboxed** ([`sandbox`]). Only what is inside `root` is served;
    /// the page cannot communicate externally, navigate away, or call mycoder.
    /// A `path` outside `root` shows an error (never silently falls back to `file://`).
    pub fn sandboxed(root: impl Into<PathBuf>, path: impl Into<PathBuf>, theme: Theme) -> Self {
        let (root, path) = (root.into(), path.into());
        let url = sandbox::url_for(&root, &path);
        let error = url
            .is_none()
            .then(|| i18n::t!("webview.outside_sandbox").to_string());
        let mut view = Self::local_file(path, theme);
        view.url = url;
        view.error = error;
        view.sandbox_root = Some(root);
        view
    }

    pub fn is_sandboxed(&self) -> bool {
        self.sandbox_root.is_some()
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Applies the `html_preview_evict_minutes` setting (`0` = never auto-evict).
    /// Changing it while hidden with the timer running does not rearm it (takes effect on the next hide; good enough).
    pub fn set_evict_minutes(&mut self, minutes: u64) {
        if debug_evict_override().is_some() {
            return; // during offscreen verification, prefer the shortened env value
        }
        self.evict_after = match minutes {
            0 => None,
            minutes => Some(Duration::from_secs(minutes * 60)),
        };
    }

    /// Syncs whether the parent tab is the visible target. On transitioning to hidden, returns the focus request to GPUI,
    /// and if it stays hidden for `evict_after`, arms the eviction timer (lazy recreation on redisplay).
    pub fn set_active(&mut self, active: bool, focus: bool, cx: &mut Context<Self>) {
        if self.active == active {
            if active && focus {
                self.set_key_focus(true);
            }
            return;
        }
        self.active = active;
        // Show/hide the line "Close the foreground UI to return to the view" (render is cached, so notify).
        cx.notify();
        // Clear the eviction timer on redisplay, arm it on hiding (so rapid tab switching does not
        // produce a white frame from evict → immediate recreation; cancellation always comes first).
        self._evict_task = None;
        if !active {
            self.schedule_evict(cx);
            // Return the focus request to GPUI before hiding (in environments where a native child view absorbs keys,
            // this prevents a hidden WebView from continuing to absorb them).
            self.set_key_focus(false);
        }
        // A Web tab that failed to load shows the reason with its contents hidden even while visible (render).
        let visible = active && self.load_failure().is_none();
        if visible {
            self.set_key_focus(focus);
        }
    }

    /// Arms the eviction timer if hidden for `evict_after` (the actual eviction is `evict_if_hidden`).
    fn schedule_evict(&mut self, cx: &mut Context<Self>) {
        let Some(evict_after) = self.evict_after else {
            return;
        };
        self._evict_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(evict_after).await;
            let _ = this.update(cx, |view, _| view.evict_if_hidden());
        }));
    }

    /// Eviction body when the timer fires. Does nothing if visible again (defensive; normally dropping the task prevents firing).
    fn evict_if_hidden(&mut self) {
        if self.active {
            return;
        }
        // There is no native WebView here (nothing to evict). Treat the Web Inspector
        // indicator as gone with the WebView (do not leave it lit or reopen it unexpectedly on redisplay).
        self.devtools = Devtools::default();
    }

    pub fn reload(&mut self) {
        // A Web tab that failed to load returns to the assumption that the original URL, not the failed page, will be reloaded
        // (the actual reload is the job of an environment with a WebView; here only the state is restored).
        if let Some(web) = self.web.as_mut() {
            if web.failed.take().is_some() {
                web.loading = true;
                return;
            }
        }
    }

    pub fn focus(&mut self) {
        self.set_key_focus(true);
    }

    /// Gives / returns keyboard-focus ownership **without changing the visible state**. `false` means
    /// "subsequent keys belong to GPUI". Where a native child view exists, this reaches the OS as well,
    /// but with no OS child view here, only the recorded request ([`Self::wants_key_focus`]) is real.
    pub fn set_key_focus(&mut self, owns: bool) {
        let owns = owns && self.active; // do not give keys to a hidden view
        self.key_focus = owns;
        self.focus_when_ready = owns; // before lazy creation, this takes effect at creation
    }

    /// Whether this WebView is assumed to hold keyboard focus (a recorded request, not OS truth).
    pub fn wants_key_focus(&self) -> bool {
        self.key_focus
    }

    /// Whether it is synced as the visible target (i.e. its contents may be shown).
    /// An externally observable point for checking that the "hide during overlays" decision is in effect.
    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl Render for WebViewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fallback = self
            .error
            .clone()
            .or_else(|| (!is_supported()).then(|| i18n::t!("webview.unsupported")));
        if let Some(error) = fallback {
            let headline = if self.web.is_some() {
                i18n::t!("webview.web_failed")
            } else {
                i18n::t!("webview.failed")
            };
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .bg(self.theme.bg1)
                .text_color(self.theme.fg2)
                .child(headline)
                .child(div().max_w(px(640.)).text_size(px(11.)).child(error))
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(self.theme.fg2)
                        .child(self.path.to_string_lossy().to_string()),
                )
                .into_any_element();
        }

        // Web tab load failure (e.g. dev server not running). Hide the contents and
        // show the reason and how to return here (never reached here, since no loading occurs).
        if let Some(failure) = self.load_failure() {
            let target = self
                .url
                .as_deref()
                .map(localhost::display_label)
                .unwrap_or_default();
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .bg(self.theme.bg1)
                .text_color(self.theme.fg2)
                .child(
                    div()
                        .text_color(self.theme.fg1)
                        .child(i18n::t!("webview.unreachable", "target" => target)),
                )
                .child(
                    div()
                        .max_w(px(640.))
                        .text_size(px(11.))
                        .child(failure.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .child(i18n::t!("webview.unreachable_hint")),
                )
                .into_any_element();
        }

        let view = cx.entity();
        // Present in the render tree but hidden = while yielding space to a foreground overlay (`Workspace::
        // overlay_hides_native_view`). An unselected tab is not in the render tree, so this is
        // only the "overlay open" case. Silently showing an empty bg1 surface would look like "the preview vanished",
        // so write one line explaining how to return.
        let hidden_by_overlay = !self.active;
        div()
            .size_full()
            .relative()
            .bg(self.theme.bg1)
            .when(hidden_by_overlay, |element| {
                element.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(self.theme.fg2)
                        .child(i18n::t!("webview.hidden_by_overlay")),
                )
            })
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx: &mut App| {
                        view.update(cx, |view, cx| {
                            // No native child view is created here (no frame sync needed either).
                            let _ = (view, bounds, window, cx);
                        });
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

/// Default eviction grace period (fallback before settings are applied; same as settings_core's 15-minute default).
fn default_evict_after() -> Option<Duration> {
    debug_evict_override().or(Some(Duration::from_secs(15 * 60)))
}

/// Dev-only: shortens the eviction grace period via `MYCODER_WEBVIEW_EVICT_MS=<ms>` (offscreen verification; debug only).
fn debug_evict_override() -> Option<Duration> {
    #[cfg(debug_assertions)]
    {
        return std::env::var("MYCODER_WEBVIEW_EVICT_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .map(Duration::from_millis);
    }
    #[cfg(not(debug_assertions))]
    None
}

fn file_url(path: &Path) -> Result<String, String> {
    url::Url::from_file_path(path)
        .map(|url| url.into())
        .map_err(|_| format!("Could not convert the HTML path to a file URL: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Does not give keyboard focus to a hidden preview (avoiding the reverse accident of a hidden WebView absorbing input).
    #[test]
    fn hidden_preview_never_takes_key_focus() {
        let mut view = WebViewView::local_file(std::env::temp_dir().join("a.html"), Theme::dark());
        view.set_key_focus(true);
        assert!(!view.focus_when_ready, "No focus request while hidden");
        assert!(!view.wants_key_focus());
    }

    /// Remembers the give/return intent even before lazy creation, and clears the request on return
    /// (so a stale request does not steal focus back immediately after creation).
    #[test]
    fn key_focus_request_is_remembered_before_the_webview_exists() {
        let mut view = WebViewView::local_file(std::env::temp_dir().join("a.html"), Theme::dark());
        view.active = true;
        view.set_key_focus(true);
        assert!(view.focus_when_ready, "Focus is given at creation while visible");
        assert!(view.wants_key_focus());
        view.set_key_focus(false);
        assert!(!view.focus_when_ready, "Returning also clears the request");
        assert!(!view.wants_key_focus());
    }

    fn preview(cx: &mut gpui::TestAppContext) -> gpui::Entity<WebViewView> {
        cx.new(|_| WebViewView::local_file(std::env::temp_dir().join("a.html"), Theme::dark()))
    }

    /// In this environment `</>` cannot open Web Inspector (nor does it light up).
    #[gpui::test]
    fn devtools_never_open_without_a_web_view(cx: &mut gpui::TestAppContext) {
        let view = preview(cx);
        view.update(cx, |view, cx| {
            view.toggle_devtools(cx);
            assert!(!view.is_devtools_open());
        });
    }

    /// `close_devtools` while closed reports nothing. On every render, `Workspace` calls this for Web tabs that are not visible
    /// (reporting would cause endless redraws).
    #[gpui::test]
    fn closing_closed_devtools_does_not_notify(cx: &mut gpui::TestAppContext) {
        let view = preview(cx);
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = notified.clone();
        let _subscription =
            cx.update(|cx| cx.observe(&view, move |_, _| counter.set(counter.get() + 1)));
        view.update(cx, |view, cx| view.close_devtools(cx));
        cx.run_until_parked();
        assert_eq!(notified.get(), 0);
    }

    /// Without a WebView, the page cannot hold OS keys (Esc belongs to GPUI).
    #[test]
    fn a_page_without_a_web_view_never_holds_the_keys() {
        let mut view = WebViewView::local_file(std::env::temp_dir().join("a.html"), Theme::dark());
        view.active = true;
        view.set_key_focus(true);
        assert!(view.wants_key_focus(), "Remembers the request");
        assert!(
            !view.page_has_key_focus(),
            "No OS truth without a WebView"
        );
    }

    #[test]
    fn local_html_path_becomes_file_url() {
        let path = std::env::temp_dir().join("mycoder preview/index.html");
        let url = file_url(&path).expect("An absolute path can be turned into a URL");
        assert!(url.starts_with("file://"));
        assert!(url.ends_with("mycoder%20preview/index.html"));
    }
}
