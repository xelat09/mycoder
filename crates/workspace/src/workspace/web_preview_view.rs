//! web_preview_view — the **Web tab** for viewing localhost dev servers (`TabContent::Web`, the fourth concrete Pane/Item type).
//!
//! Its contents are the `webview_view` Web tab ([`WebViewView::localhost`]), which owns the boundary of what can be loaded
//! (loopback http(s) only; external navigation and new windows go to the default browser).
//! This container only owns the toolbar placed where the editor breadcrumbs are (back / forward / reload / URL /
//! zoom / viewport width / Web Inspector toggle / open in default browser), plus centering the WebView rectangle when the
//! viewport width is narrowed. This is not a general browser: there is no field for typing arbitrary URLs
//! (the URL is display-only). Opening happens through the palette "Preview: Open localhost…", agent transcripts,
//! Markdown preview links, and `Workspace::open_url`.
//!
//! Colors are reserved for identification (UI-SPEC §1.3): the toolbar uses only bg1, fg2/fg0, and the neutral selected surface bg3, never identity colors.
//!
//! **HTML files** can also be opened in the same Web tab (built-in hosting via `webview_view::static_server`). In that case
//! we hold the handle to the folder hosted by [`StaticSource`] (hosting runs only while this tab lives), and the key is
//! the file `file://` URL ([`static_tab_key`]). The toolbar URL field shows the path relative to the folder,
//! not the tokenized URL.
//!
//! **Design Mode** (⌘⇧D, toolbar Design): pick a page element and add its HTML, computed styles, and
//! clipping (PNG) to the active thread composer (without sending). The picker is injected at document start
//! (`webview_view::design`) and only activated during Design with a nonce. Page-to-mycoder IPC is attached
//! only to Web tabs, and only messages received during Design with a matching nonce are accepted.
//!
//! **Web Inspector** (toolbar `</>`, palette "Preview: Open / Close Web Inspector") is for developers inspecting their
//! own localhost apps; Design does not use it. `webview_view` owns the open/closed state
//! (on macOS it opens in a separate window instead of inside the WebView); this container adds Esc and "close when Design starts".
//! Closing on tab close or tab switch is handled by `Workspace` (`close_tab_now` / visibility sync).

use crate::workspace::*;
use webview_view::{design, localhost, static_server, WebViewEvent, WebViewView};

/// Design Mode notifications (Workspace adds them to the composer).
///
/// Fix the recipient **at the moment of picking** (R05): capture is asynchronous, so adding to the thread that happens
/// to be active when capture finishes would put the element in another conversation if the thread changed. Emit `PickStarted`
/// at pick time and let Workspace record the recipient via [`WebPreviewView::remember_pick_target`]. When capture finishes,
/// emit `ElementPicked` (with the recorded recipient) or `PickDropped` (a stale result after reload) in pick order.
pub(crate) enum WebPreviewEvent {
    PickStarted {
        serial: u64,
    },
    ElementPicked {
        capture: Box<design::ElementCapture>,
        /// Clipping of the element (`None` if capture failed; then only text is added).
        png: Option<Vec<u8>>,
        /// Whether this pick ended Design (with Shift+click to continue, or if Design was restarted meanwhile, the value is
        /// `false` and focus is not moved to the composer).
        finished: bool,
        /// Recipient at pick time (`None` if it could not be recorded; then nothing is added).
        target: Option<PickTarget>,
    },
    PickDropped,
}

/// Recipient at pick time (R05). If the panel is gone, do not add.
#[derive(Clone)]
pub(crate) struct PickTarget {
    pub(crate) panel: gpui::WeakEntity<AgentPanel>,
    /// Persistent id of the thread that was active at pick time.
    pub(crate) thread_id: SharedString,
}

/// State during Design (`Some` only while designing).
struct DesignSession {
    /// Nonce for this Design. Only page messages with a matching nonce are accepted.
    nonce: String,
    /// Which Design session this is (R05, so a stale capture result cannot stop a new Design).
    generation: u64,
}

/// Record at pick time (checked when capture finishes, R05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PickStart {
    serial: u64,
    /// Design session number at pick time (or the last one if not currently designing).
    generation: u64,
    /// Page load number at pick time.
    navigation: u64,
}

/// A finished capture (waits its turn to be reported in pick order). `None` = discarded (stale result after reload).
struct ReadyPick {
    capture: Box<design::ElementCapture>,
    png: Option<Vec<u8>>,
    finished: bool,
}

/// Key of a Web tab (`EditorTab.path`). The tab list identifies and persists tabs by path, so store the URL (canonical form)
/// as is. File keys are absolute paths (`/…` / `C:\…`), so they cannot collide with keys starting `http://`.
/// Do not change the saved format (a window session `open_files`); older versions skip URL rows as missing files.
pub(crate) fn web_tab_key(url: &str) -> PathBuf {
    PathBuf::from(url)
}

/// If the key belongs to a Web tab, return its URL (canonical form within the allowed scope). File keys and out-of-scope URLs return `None`.
pub(crate) fn web_tab_url(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    if !(text.starts_with("http://") || text.starts_with("https://")) {
        return None;
    }
    localhost::normalize(text)
}

/// Key of an HTML Web tab opened via built-in hosting: the file `file://` URL. It collides neither with file keys (absolute paths)
/// nor with localhost Web tab keys (`http://`), and is stored as is in a window session `open_files`
/// (the hosting port and token change each launch, so the file is used as the key).
pub(crate) fn static_tab_key(file: &Path) -> Option<PathBuf> {
    static_server::file_url(file).map(PathBuf::from)
}

/// If the key belongs to an internally hosted Web tab, return its HTML file.
pub(crate) fn static_tab_file(path: &Path) -> Option<PathBuf> {
    static_server::file_of_url(path.to_str()?)
}

/// HTML opened via built-in hosting (absent for a localhost dev server).
struct StaticSource {
    /// The opened HTML file (spelling as it was opened).
    file: PathBuf,
    /// Handle to the hosted folder. Held only while this tab lives (hosting stops when all such tabs close).
    mount: static_server::StaticMount,
}

/// Viewport width (narrow the WebView rectangle and center it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Viewport {
    /// Fill the pane width.
    Full,
    /// A specified width (CSS px), applied only when narrower than the pane.
    Width(u32),
}

/// Viewport widths offered in the toolbar (representative phone / tablet / laptop values).
pub(crate) const VIEWPORT_WIDTHS: [u32; 3] = [375, 768, 1280];

/// Maximum characters shown in the tab name (page titles can be long).
pub(crate) const TAB_LABEL_MAX_CHARS: usize = 32;

pub(crate) fn truncate_label(label: &str, max_chars: usize) -> String {
    if label.chars().count() <= max_chars {
        return label.to_string();
    }
    let mut truncated: String = label.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

/// Zoom steps (same increments as browser ⌘+ / ⌘-).
const ZOOM_STEPS: [f64; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// Zoom moved one step in `direction` (+1 / -1) from the current value; stops at the ends.
fn next_zoom(current: f64, direction: i32) -> f64 {
    if direction > 0 {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > current + 0.001)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|step| *step < current - 0.001)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// A Web tab: holds one [`WebViewView`] carrying the OS WebView, with a toolbar above it.
/// No editing, saving, LSP, or hot exit involvement (a display-only tab like image / PDF tabs).
pub(crate) struct WebPreviewView {
    /// URL at open time (for localhost, the same canonical form as the tab key; for hosting, the tokenized URL). Does not change
    /// when navigating within the page. The current URL is [`Self::current_url`].
    url: String,
    /// The OS WebView. `None` on systems that cannot host it (Linux), where a fallback view is shown.
    viewer: Option<Entity<WebViewView>>,
    /// HTML opened via built-in hosting (`None` for a localhost dev server).
    source: Option<StaticSource>,
    viewport: Viewport,
    design: Option<DesignSession>,
    /// Number of times Design was started (R05).
    design_generation: u64,
    /// Number of times page loading started (R05, discarding results picked before a reload).
    navigation: u64,
    /// Sequence number for picks (next to assign) and the next number to report (R05, so reported order is pick order even
    /// if capture finishes in reverse order).
    next_pick: u64,
    next_emit: u64,
    ready_picks: std::collections::BTreeMap<u64, Option<ReadyPick>>,
    /// Recipient at pick time (recorded by Workspace on `PickStarted`).
    pick_targets: HashMap<u64, PickTarget>,
    /// For tests: how many reloads were requested (test windows have no WebView, so no actual load occurs).
    #[cfg(test)]
    reload_requests: usize,
    theme: Theme,
    focus_handle: FocusHandle,
    _viewer_subscriptions: Vec<Subscription>,
}

impl EventEmitter<WebPreviewEvent> for WebPreviewView {}

impl WebPreviewView {
    pub(crate) fn new(url: &str, theme: Theme, cx: &mut Context<Self>) -> Self {
        Self::with_source(url, None, theme, cx)
    }

    /// Open an HTML file in a Web tab using built-in hosting. `mount` is the handle hosting the file folder,
    /// held until this tab closes. `url` is `mount.url_for(&file)` (the caller validates it first).
    pub(crate) fn new_static(
        file: PathBuf,
        mount: static_server::StaticMount,
        url: &str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_source(url, Some(StaticSource { file, mount }), theme, cx)
    }

    fn with_source(
        url: &str,
        source: Option<StaticSource>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let viewer = webview_view::is_supported().then(|| {
            let viewer_theme = theme.clone();
            let url = url.to_string();
            cx.new(move |cx| {
                let mut viewer = WebViewView::localhost(&url, viewer_theme, cx);
                // The Design Mode picker and IPC can only be attached when the WebView is created. Normally this does nothing.
                viewer.add_initialization_script(design::picker_script());
                viewer.enable_ipc();
                viewer
            })
        });
        let mut subscriptions = Vec::new();
        if let Some(viewer) = &viewer {
            // Redraw the toolbar and tab name on load, title change, or failure.
            subscriptions.push(cx.observe(viewer, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe(viewer, Self::on_viewer_event));
        }
        Self {
            url: url.to_string(),
            viewer,
            source,
            viewport: Viewport::Full,
            design: None,
            design_generation: 0,
            navigation: 0,
            next_pick: 0,
            next_emit: 0,
            ready_picks: std::collections::BTreeMap::new(),
            pick_targets: HashMap::new(),
            #[cfg(test)]
            reload_requests: 0,
            theme,
            focus_handle: cx.focus_handle(),
            _viewer_subscriptions: subscriptions,
        }
    }

    fn on_viewer_event(
        &mut self,
        _viewer: Entity<WebViewView>,
        event: &WebViewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            // A reloaded document has no picker state, so Design ends. An element being captured belongs to the old page,
            // so even when capture finishes, do not add it (R05).
            WebViewEvent::PageLoad {
                finished: false, ..
            } => self.on_page_load_started(cx),
            WebViewEvent::PageLoad { .. } | WebViewEvent::TitleChanged(_) => cx.notify(),
            WebViewEvent::Message { sender, body } => self.on_design_message(sender, body, cx),
        }
    }

    /// For tests: enter the designing state without a WebView (test windows cannot create a native WebView).
    #[cfg(test)]
    pub(crate) fn force_design_for_test(&mut self) {
        self.design_generation += 1;
        self.design = Some(DesignSession {
            nonce: design::new_nonce(),
            generation: self.design_generation,
        });
    }

    /// For tests: page loading started (trigger a reload without a WebView).
    #[cfg(test)]
    pub(crate) fn begin_navigation_for_test(&mut self, cx: &mut Context<Self>) {
        self.on_page_load_started(cx);
    }

    /// For tests: how many reloads were requested.
    #[cfg(test)]
    pub(crate) fn reload_requests(&self) -> usize {
        self.reload_requests
    }

    #[cfg(any(test, debug_assertions))]
    pub(crate) fn is_designing(&self) -> bool {
        self.design.is_some()
    }

    /// Start / stop Design (⌘⇧D, toolbar). Returns `false` if it could not start (no WebView yet).
    pub(crate) fn toggle_design(&mut self, cx: &mut Context<Self>) -> bool {
        if self.design.is_some() {
            self.stop_design(cx);
            return true;
        }
        self.start_design(cx)
    }

    fn start_design(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(viewer) = self.viewer.clone() else {
            return false;
        };
        // A page that failed to load (dev server not running, etc.) has nothing to pick.
        if viewer.read(cx).load_failure().is_some() {
            return false;
        }
        // Design does not use Web Inspector (the injected page script obtains clippings and computed styles).
        // Do not leave it open (having both Inspector element selection and Design selection active makes it ambiguous which one picked).
        viewer.update(cx, |viewer, cx| viewer.close_devtools(cx));
        let nonce = design::new_nonce();
        if !viewer
            .read(cx)
            .evaluate_script(&design::start_script(&nonce))
        {
            return false;
        }
        self.design_generation += 1;
        self.design = Some(DesignSession {
            nonce,
            generation: self.design_generation,
        });
        // Pass keys to the WebView so Esc can be handled inside the page.
        viewer.update(cx, |viewer, _| viewer.set_key_focus(true));
        cx.notify();
        true
    }

    pub(crate) fn stop_design(&mut self, cx: &mut Context<Self>) {
        if self.design.take().is_none() {
            return;
        }
        if let Some(viewer) = &self.viewer {
            viewer.read(cx).evaluate_script(design::STOP_SCRIPT);
        }
        cx.notify();
    }

    /// A message from the page. Accept only messages from a localhost document during Design with a matching nonce and the
    /// expected shape and size.
    fn on_design_message(&mut self, sender: &str, body: &str, cx: &mut Context<Self>) {
        let nonce = self.design.as_ref().map(|session| session.nonce.as_str());
        match design::accept_message(nonce, sender, body) {
            Ok(design::DesignMessage::Cancel) => {
                // Esc inside the page; the picker cleans itself up.
                self.design = None;
                cx.notify();
            }
            Ok(design::DesignMessage::Pick { multi, capture }) => {
                self.capture_pick(capture, multi, cx)
            }
            Err(rejected) => {
                // Simply discard it (a forged message from the page has no effect). Print the reason only in development builds.
                if cfg!(debug_assertions) {
                    eprintln!("design: discarded a message from the page: {rejected:?}");
                }
            }
        }
    }

    /// Loading started: Design ends and any element being captured belongs to the old page (R05).
    fn on_page_load_started(&mut self, cx: &mut Context<Self>) {
        self.design = None;
        self.navigation += 1;
        cx.notify();
    }

    /// Element picked: record the sequence number and the current Design/page numbers, and ask Workspace to record
    /// the recipient (`PickStarted`, R05).
    pub(crate) fn begin_pick(&mut self, cx: &mut Context<Self>) -> PickStart {
        let start = PickStart {
            serial: self.next_pick,
            generation: self
                .design
                .as_ref()
                .map_or(self.design_generation, |session| session.generation),
            navigation: self.navigation,
        };
        self.next_pick += 1;
        cx.emit(WebPreviewEvent::PickStarted {
            serial: start.serial,
        });
        start
    }

    /// Record the recipient at pick time from Workspace (handler for `PickStarted`).
    pub(crate) fn remember_pick_target(&mut self, serial: u64, target: PickTarget) {
        self.pick_targets.insert(serial, target);
    }

    /// Clip the picked element before reporting it. Even if clipping fails, still add the text.
    fn capture_pick(
        &mut self,
        capture: Box<design::ElementCapture>,
        multi: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(viewer) = self.viewer.clone() else {
            return;
        };
        let start = self.begin_pick(cx);
        let (sender, receiver) = futures::channel::oneshot::channel();
        let started = viewer.read(cx).capture_element(
            &capture.element.rect,
            capture.page.viewport_width,
            Box::new(move |result| {
                // If the receiver (this view) is already gone, there is simply nowhere to deliver it.
                sender.send(result).ok();
            }),
        );
        cx.spawn(async move |this, cx| {
            let result = match started {
                Ok(()) => receiver
                    .await
                    .unwrap_or_else(|_| Err("the snapshot was dropped".to_string())),
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.finish_pick(start, capture, multi, result, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Capture finished (R05). Discard if the page was reloaded after the pick. If Design was restarted,
    /// neither stop nor advance the new Design (and do not steal focus). Reports are made in pick order.
    pub(crate) fn finish_pick(
        &mut self,
        start: PickStart,
        capture: Box<design::ElementCapture>,
        multi: bool,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        if self.navigation != start.navigation {
            self.ready_picks.insert(start.serial, None);
            self.flush_picks(cx);
            return;
        }
        let png = match result {
            Ok(png) => Some(png),
            Err(error) => {
                eprintln!("design: could not clip the element: {error}");
                None
            }
        };
        let same_session = self
            .design
            .as_ref()
            .is_some_and(|session| session.generation == start.generation);
        let continuing = multi && same_session;
        if same_session {
            if continuing {
                if let Some(viewer) = &self.viewer {
                    viewer.read(cx).evaluate_script(design::RESUME_SCRIPT);
                }
            } else {
                self.stop_design(cx);
            }
        }
        let mut capture = capture;
        // Internally hosted pages are passed as file paths, not tokenized URLs (which change every launch and are meaningless
        // to the AI); the agent fixes the file itself.
        if let Some(file) = self.served_file(&capture.page.url) {
            capture.page.url = file.display().to_string();
        }
        #[cfg(debug_assertions)]
        debug_dump_capture(&capture, png.as_deref());
        self.ready_picks.insert(
            start.serial,
            Some(ReadyPick {
                capture,
                png,
                finished: same_session && !continuing,
            }),
        );
        self.flush_picks(cx);
    }

    /// Report finished captures in pick order (later numbers wait until earlier ones finish).
    fn flush_picks(&mut self, cx: &mut Context<Self>) {
        while let Some(ready) = self.ready_picks.remove(&self.next_emit) {
            let serial = self.next_emit;
            self.next_emit += 1;
            let target = self.pick_targets.remove(&serial);
            match ready {
                Some(pick) => cx.emit(WebPreviewEvent::ElementPicked {
                    capture: pick.capture,
                    png: pick.png,
                    finished: pick.finished,
                    target,
                }),
                None => cx.emit(WebPreviewEvent::PickDropped),
            }
        }
        cx.notify();
    }

    /// URL at open time (read by the debug probe `WEB_PREVIEW_PROBE=state` and tests).
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// HTML file opened via built-in hosting (`None` for a localhost dev server; read by the debug probe and
    /// tests).
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn static_file(&self) -> Option<&Path> {
        self.source.as_ref().map(|source| source.file.as_path())
    }

    /// Folder hosted internally (spellings to compare with file-watcher paths: the real path and the spelling at open time).
    pub(crate) fn static_roots(&self) -> Vec<PathBuf> {
        let Some(source) = &self.source else {
            return Vec::new();
        };
        let mut roots = vec![source.mount.root().to_path_buf()];
        if let Some(parent) = source.file.parent() {
            if parent != source.mount.root() {
                roots.push(parent.to_path_buf());
            }
        }
        roots
    }

    /// Short form: `localhost:5173/app` for localhost, `site/about.html` for built-in hosting
    /// (hosted folder name + relative path; never show a tokenized URL).
    fn display_label(&self, url: &str) -> String {
        let Some(source) = &self.source else {
            return localhost::display_label(url);
        };
        let folder = source
            .mount
            .root()
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        match source.mount.relative_path_of(url) {
            Some(relative) if folder.is_empty() => relative,
            Some(relative) => format!("{folder}/{relative}"),
            None => localhost::display_label(url),
        }
    }

    /// The on-disk file pointed to by an internally hosted page URL (`None` for localhost or out-of-scope URLs).
    /// Spelling follows the folder as opened (the form shown in Explorer; do not expose Windows `\\?\`).
    fn served_file(&self, url: &str) -> Option<PathBuf> {
        let source = self.source.as_ref()?;
        let relative = source.mount.relative_path_of(url)?;
        let folder = source.file.parent().unwrap_or(source.mount.root());
        Some(folder.join(relative))
    }

    /// Tooltip for the URL field: the URL for localhost, the on-disk file for built-in hosting.
    fn url_tooltip(&self, url: &str) -> String {
        let Some(source) = &self.source else {
            return url.to_string();
        };
        let file = self.served_file(url).unwrap_or_else(|| source.file.clone());
        i18n::t!("webtab.static_tip", "path" => file.display())
    }

    /// The currently viewed URL (follows in-page navigation). Without a WebView, the URL at open time.
    pub(crate) fn current_url(&self, cx: &App) -> String {
        self.viewer
            .as_ref()
            .and_then(|viewer| viewer.read(cx).current_url().map(str::to_string))
            .unwrap_or_else(|| self.url.clone())
    }

    /// Tab name: the document title if available, otherwise the short form like `localhost:5173/app`.
    /// Truncate to [`TAB_LABEL_MAX_CHARS`] characters so one tab does not consume the whole tab bar.
    pub(crate) fn tab_label(&self, cx: &App) -> String {
        let label = self
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.read(cx).page_title().map(str::to_string))
            .unwrap_or_else(|| self.display_label(&self.current_url(cx)));
        truncate_label(&label, TAB_LABEL_MAX_CHARS)
    }

    pub(crate) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_theme(theme));
        }
        cx.notify();
    }

    /// Sync visibility in the parent layout to the native child view (same rule as HTML preview / PDF).
    pub(crate) fn set_surface_active(&mut self, active: bool, focus: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| viewer.set_active(active, focus, cx));
        }
    }

    /// Give OS keyboard focus to the WebView / return it to GPUI (without changing visibility).
    pub(crate) fn set_key_focus(&mut self, owns: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_key_focus(owns));
        }
    }

    /// Relay the `html_preview_evict_minutes` setting (the reclamation valve for hidden WebViews is shared with HTML / PDF).
    pub(crate) fn set_evict_minutes(&mut self, minutes: u64, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.set_evict_minutes(minutes));
        }
    }

    pub(crate) fn has_native_viewer(&self) -> bool {
        self.viewer.is_some()
    }

    /// Whether it is synced to a state where the WebView may be shown (`false` during an overlay; a test observation point).
    #[cfg(test)]
    pub(crate) fn is_surface_active(&self, cx: &App) -> bool {
        self.viewer
            .as_ref()
            .is_some_and(|viewer| viewer.read(cx).is_active())
    }

    /// Whether the WebView is assumed to hold keyboard focus (records requests; a test observation point).
    #[cfg(test)]
    pub(crate) fn wants_key_focus(&self, cx: &App) -> bool {
        self.viewer
            .as_ref()
            .is_some_and(|viewer| viewer.read(cx).wants_key_focus())
    }

    pub(crate) fn set_viewport(&mut self, viewport: Viewport, cx: &mut Context<Self>) {
        if self.viewport != viewport {
            self.viewport = viewport;
            cx.notify();
        }
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.reload_requests += 1;
        }
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| {
                viewer.reload();
                cx.notify();
            });
        }
    }

    fn zoom(&self, cx: &App) -> f64 {
        self.viewer
            .as_ref()
            .map_or(1.0, |viewer| viewer.read(cx).zoom())
    }

    /// Move zoom one step (`direction` = +1 / -1). 0 restores 100%.
    pub(crate) fn step_zoom(&mut self, direction: i32, cx: &mut Context<Self>) {
        let next = if direction == 0 {
            1.0
        } else {
            next_zoom(self.zoom(cx), direction)
        };
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| {
                viewer.set_zoom(next);
                cx.notify();
            });
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.go_back());
        }
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, _| viewer.go_forward());
        }
    }

    /// Open / close Web Inspector (toolbar `</>`, palette). On macOS it opens in a separate window
    /// (`webview_view` does not attach it inside the WebView). On Windows, where there is no close handle, only open.
    pub(crate) fn toggle_devtools(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| viewer.toggle_devtools(cx));
        }
    }

    /// Close Web Inspector (Esc, closing the Web tab, switching tabs, or starting Design).
    /// Does nothing if not open (`Workspace` calls this on every draw).
    pub(crate) fn close_devtools(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &self.viewer {
            viewer.update(cx, |viewer, cx| viewer.close_devtools(cx));
        }
    }

    /// Whether Web Inspector is open (the lit `</>` indicator).
    pub(crate) fn is_devtools_open(&self, cx: &App) -> bool {
        self.viewer
            .as_ref()
            .is_some_and(|viewer| viewer.read(cx).is_devtools_open())
    }

    /// Whether OS keyboard focus is currently in the page (inside the WebView), used to decide whether Esc belongs to the page.
    fn page_has_key_focus(&self, cx: &App) -> bool {
        self.viewer
            .as_ref()
            .is_some_and(|viewer| viewer.read(cx).page_has_key_focus())
    }

    /// Open the currently viewed page in the default browser.
    fn open_in_browser(&self, cx: &App) {
        localhost::open_in_browser(&self.current_url(cx));
    }

    /// Dev only: read the loaded page contents via a script and print them to stderr
    /// (WKWebView content does not appear in offscreen images, so the page side is verified this way).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_evaluate(&self, label: String, script: &str, cx: &App) {
        let Some(viewer) = &self.viewer else {
            eprintln!("WEB_PREVIEW_PROBE {label}: no WebView");
            return;
        };
        let ran = viewer
            .read(cx)
            .evaluate_script_with_callback(script, move |result| {
                eprintln!("WEB_PREVIEW_PROBE {label}: {result}");
            });
        if !ran {
            eprintln!("WEB_PREVIEW_PROBE: WebView has not been created yet (before display)");
        }
    }

    /// Dev only: trigger hover / selection via the picker debug hook (`__mycoderDesignDebug`).
    /// Goes through the same path as a real click (clip → composer). Debug builds only.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_design(&self, action: &str, selector: &str, cx: &App) {
        let Some(viewer) = &self.viewer else {
            return;
        };
        let selector = serde_json::Value::String(selector.to_string()).to_string();
        let script = match action {
            "hover" => format!("window.__mycoderDesignDebug.hover({selector})"),
            "pick" => format!("window.__mycoderDesignDebug.pick({selector}, false)"),
            _ => format!("window.__mycoderDesignDebug.pick({selector}, true)"),
        };
        let label = format!("design {action} {selector}");
        viewer
            .read(cx)
            .evaluate_script_with_callback(&script, move |result| {
                eprintln!("WEB_PREVIEW_PROBE {label}: {result}");
            });
    }

    /// Dev only: capture the entire visible area to a PNG (to check whether the hover outline appears over the page).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_snapshot_view(&self, path: PathBuf, cx: &App) {
        let Some(viewer) = &self.viewer else {
            return;
        };
        let started = viewer
            .read(cx)
            .capture_visible(Box::new(move |result| match result {
                Ok(png) => match std::fs::write(&path, png) {
                    Ok(()) => eprintln!("WEB_PREVIEW_PROBE snapshot: {}", path.display()),
                    Err(error) => eprintln!("WEB_PREVIEW_PROBE snapshot: could not write: {error}"),
                },
                Err(error) => eprintln!("WEB_PREVIEW_PROBE snapshot: could not capture: {error}"),
            }));
        if let Err(error) = started {
            eprintln!("WEB_PREVIEW_PROBE snapshot: could not start capture: {error}");
        }
    }

    /// Square icon button in the toolbar (19px, bg2 on hover). `selected` is the lit state while open
    /// (same neutral surface bg3 + fg0 as the `Design` chip, no identity colors).
    fn icon_button(
        &self,
        id: &'static str,
        icon: &'static str,
        enabled: bool,
        selected: bool,
        tip: String,
    ) -> Stateful<Div> {
        let theme = &self.theme;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(19.))
            .rounded(px(5.))
            .when(selected, |button| button.bg(theme.bg3))
            .when(enabled, |button| {
                button.cursor_pointer().hover(|style| style.bg(theme.bg2))
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(12.))
                    .flex_none()
                    .text_color(if selected {
                        theme.fg0
                    } else if enabled {
                        theme.fg1
                    } else {
                        theme.fg2.alpha(0.5)
                    }),
            )
            .tooltip(Tooltip::text(tip, theme.clone()))
    }

    /// Text chip (viewport width, zoom level). When selected, neutral surface bg3 + fg0.
    fn text_chip(
        &self,
        id: impl Into<gpui::ElementId>,
        label: String,
        selected: bool,
    ) -> Stateful<Div> {
        let theme = &self.theme;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .h(px(19.))
            .px(px(6.))
            .rounded(px(5.))
            .text_size(px(10.5))
            .cursor_pointer()
            .text_color(if selected { theme.fg0 } else { theme.fg2 })
            .when(selected, |chip| chip.bg(theme.bg3))
            .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
            .child(label)
    }

    fn separator(&self) -> Div {
        div()
            .flex_none()
            .w(px(1.))
            .h(px(12.))
            .mx(px(4.))
            .bg(self.theme.border)
    }

    /// Toolbar placed where the editor breadcrumbs are (26px).
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let (can_back, can_forward, loading) = self
            .viewer
            .as_ref()
            .map(|viewer| {
                let viewer = viewer.read(cx);
                (
                    viewer.can_go_back(),
                    viewer.can_go_forward(),
                    viewer.is_loading(),
                )
            })
            .unwrap_or((false, false, false));
        let current = self.current_url(cx);
        let zoom = self.zoom(cx);
        let designing = self.design.is_some();
        let devtools_open = self.is_devtools_open(cx);
        let mut viewport_chips = vec![self
            .text_chip(
                "web-viewport-full",
                i18n::t!("webtab.viewport_full"),
                self.viewport == Viewport::Full,
            )
            .tooltip(Tooltip::text(
                i18n::t!("webtab.viewport_full_tip"),
                theme.clone(),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.set_viewport(Viewport::Full, cx);
                }),
            )];
        for width in VIEWPORT_WIDTHS {
            viewport_chips.push(
                self.text_chip(
                    ("web-viewport", width as usize),
                    width.to_string(),
                    self.viewport == Viewport::Width(width),
                )
                .tooltip(Tooltip::text(
                    i18n::t!("webtab.viewport_tip", "width" => width),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.set_viewport(Viewport::Width(width), cx);
                    }),
                ),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .h(px(BREADCRUMB_HEIGHT))
            .px(px(8.))
            .flex_none()
            .bg(theme.bg1)
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg2)
            .child(
                self.icon_button(
                    "web-back",
                    "icons/arrow-left.svg",
                    can_back,
                    false,
                    i18n::t!("webtab.back_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.go_back(cx);
                    }),
                ),
            )
            .child(
                self.icon_button(
                    "web-forward",
                    "icons/arrow-right.svg",
                    can_forward,
                    false,
                    i18n::t!("webtab.forward_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.go_forward(cx);
                    }),
                ),
            )
            .child(
                self.icon_button(
                    "web-reload",
                    "icons/refresh-cw.svg",
                    true,
                    false,
                    i18n::t!("webtab.reload_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.reload(cx);
                    }),
                ),
            )
            // The URL is display-only (no field for arbitrary URLs). During Design, replace it with an operation hint.
            .child(
                div()
                    .id("web-url")
                    .flex_1()
                    .min_w_0()
                    .ml(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(if designing { theme.fg0 } else { theme.fg1 })
                    .child(SharedString::from(if designing {
                        i18n::t!("design.hint")
                    } else if loading {
                        format!("{} …", self.display_label(&current))
                    } else {
                        self.display_label(&current)
                    }))
                    .tooltip(Tooltip::text(self.url_tooltip(&current), theme.clone())),
            )
            .child(
                self.text_chip("web-zoom-out", "−".to_string(), false)
                    .tooltip(Tooltip::text(
                        i18n::t!("webtab.zoom_out_tip"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.step_zoom(-1, cx);
                        }),
                    ),
            )
            .child(
                self.text_chip(
                    "web-zoom-reset",
                    format!("{}%", (zoom * 100.0).round() as i64),
                    false,
                )
                .tooltip(Tooltip::text(
                    i18n::t!("webtab.zoom_reset_tip"),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.step_zoom(0, cx);
                    }),
                ),
            )
            .child(
                self.text_chip("web-zoom-in", "+".to_string(), false)
                    .tooltip(Tooltip::text(i18n::t!("webtab.zoom_in_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.step_zoom(1, cx);
                        }),
                    ),
            )
            .child(self.separator())
            .children(viewport_chips)
            .child(self.separator())
            .child(
                div()
                    .id("web-design")
                    .debug_selector(|| "web-design".to_string())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(19.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .text_size(px(10.5))
                    .cursor_pointer()
                    .text_color(if designing { theme.fg0 } else { theme.fg1 })
                    .when(designing, |chip| chip.bg(theme.bg3))
                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                    .child(
                        svg()
                            .path("icons/mouse-pointer-click.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(if designing { theme.fg0 } else { theme.fg1 }),
                    )
                    .child(SharedString::from(i18n::t!("design.toggle")))
                    .tooltip(Tooltip::text(
                        format!(
                            "{}  {}",
                            i18n::t!("design.toggle_tip"),
                            keymap_core::keystroke_label("cmd-shift-d")
                        ),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _, window, cx| {
                            cx.stop_propagation();
                            // Go through the same entry as ⌘⇧D (it also shows the notice when starting is not possible).
                            window.dispatch_action(Box::new(ToggleDesignMode), cx);
                        }),
                    ),
            )
            // Web Inspector (for developers inspecting their own localhost app). Toggles on each press.
            // Lit while open, and the tooltip changes to "Close".
            .child(
                self.icon_button(
                    "web-devtools",
                    "icons/code-xml.svg",
                    self.viewer.is_some(),
                    devtools_open,
                    if devtools_open {
                        i18n::t!("webtab.devtools_close_tip")
                    } else {
                        i18n::t!("webtab.devtools_tip")
                    },
                )
                .debug_selector(|| "web-devtools".to_string())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_this, _, window, cx| {
                        cx.stop_propagation();
                        // Goes through the same action as the palette.
                        window.dispatch_action(Box::new(ToggleWebInspector), cx);
                    }),
                ),
            )
            .child(
                self.icon_button(
                    "web-open-browser",
                    "icons/external-link.svg",
                    true,
                    false,
                    i18n::t!("webtab.open_browser_tip"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.open_in_browser(cx);
                    }),
                ),
            )
    }
}

/// Dev only: setting `MYCODER_DESIGN_CAPTURE_DIR=<dir>` writes the clipping (PNG) of a picked element and the text added to the composer
/// to `element-<n>.png` / `element-<n>.md` (WKWebView content does not appear in offscreen images, so this lets you
/// visually check that the clipping is correct). Debug builds only.
#[cfg(debug_assertions)]
fn debug_dump_capture(capture: &design::ElementCapture, png: Option<&[u8]>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    let Some(directory) = std::env::var_os("MYCODER_DESIGN_CAPTURE_DIR").map(PathBuf::from) else {
        return;
    };
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let base = directory.join(format!("element-{serial}"));
    if let Some(png) = png {
        if let Err(error) = std::fs::write(base.with_extension("png"), png) {
            eprintln!("DESIGN_CAPTURE: could not write PNG: {error}");
        }
    }
    if let Err(error) = std::fs::write(
        base.with_extension("md"),
        design::format_for_prompt(capture),
    ) {
        eprintln!("DESIGN_CAPTURE: could not write text: {error}");
    }
    eprintln!(
        "DESIGN_CAPTURE: {} ({} bytes png)",
        base.display(),
        png.map_or(0, <[u8]>::len)
    );
}

impl Focusable for WebPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WebPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let body = match self.viewer.clone() {
            // Linux (no WebView support): show the reason and an alternative (do not silently show nothing).
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("webtab.unsupported")))
                .child(
                    div()
                        .text_size(px(10.))
                        .child(SharedString::from(self.url.clone())),
                )
                .into_any_element(),
            Some(viewer) => {
                let full = self.viewport == Viewport::Full;
                // When narrowed, center the WebView rectangle and leave bg0 margins on both sides
                // (the native rectangle is sized by this div, i.e. the `webview_view` canvas).
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .when(!full, |stage| stage.bg(theme.bg0))
                    .child(
                        div()
                            .h_full()
                            .map(|frame| match self.viewport {
                                Viewport::Full => frame.w_full(),
                                Viewport::Width(width) => frame
                                    .w(px(width as f32))
                                    .max_w_full()
                                    .border_x_1()
                                    .border_color(theme.border),
                            })
                            .child(viewer.cached(StyleRefinement::default().size_full())),
                    )
                    .into_any_element()
            }
        };
        div()
            .key_context("WebPreview")
            .track_focus(&self.focus_handle(cx))
            // Esc while keys are going to the GPUI side (toolbar etc.) during Design. Esc inside the page is
            // handled by the picker, which reports it.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.design.is_some() {
                    cx.stop_propagation();
                    this.stop_design(cx);
                    return;
                }
                // Esc with keys on the GPUI side (toolbar etc.) closes Web Inspector. Esc while the page holds OS
                // keyboard focus belongs to the page (even an unused Esc climbs the responder chain and reaches here;
                // do not also close Inspector while debugging an app whose modal closes with Esc).
                if this.is_devtools_open(cx) && !this.page_has_key_focus(cx) {
                    cx.stop_propagation();
                    this.close_devtools(cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .child(self.render_toolbar(cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_tab_keys_round_trip_and_never_match_files() {
        let key = web_tab_key("http://localhost:5173/");
        assert_eq!(web_tab_url(&key).as_deref(), Some("http://localhost:5173/"));
        assert_eq!(web_tab_url(Path::new("/tmp/project/index.html")), None);
        assert_eq!(web_tab_url(Path::new("C:\\work\\index.html")), None);
        // Out-of-scope URLs smuggled into the saved format are not opened as Web tabs.
        assert_eq!(web_tab_url(Path::new("https://example.com/")), None);
    }

    #[test]
    fn long_titles_are_cut_for_the_tab() {
        assert_eq!(truncate_label("Vite App", 32), "Vite App");
        let long = "é".repeat(40);
        let cut = truncate_label(&long, 32);
        assert_eq!(cut.chars().count(), 32);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn zoom_steps_like_a_browser_and_stop_at_the_ends() {
        assert_eq!(next_zoom(1.0, 1), 1.1);
        assert_eq!(next_zoom(1.0, -1), 0.9);
        assert_eq!(next_zoom(2.0, 1), 2.0);
        assert_eq!(next_zoom(0.5, -1), 0.5);
        // Values between steps snap to the nearest step.
        assert_eq!(next_zoom(1.05, 1), 1.1);
        assert_eq!(next_zoom(1.05, -1), 1.0);
    }
}
