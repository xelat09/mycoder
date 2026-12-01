//! web_tabs — the entry point for opening URLs and management of Web tabs (`web_preview_view`).
//!
//! All URL opening goes through one path here, [`Workspace::open_url`]: localhost URLs (within
//! `webview_view::localhost`) open in Web tabs, other http(s) URLs in the default browser. Links in agent transcripts
//! and Markdown preview links go through here (terminal URL clicks will be connected later).

use crate::workspace::*;
use webview_view::localhost;
use webview_view::static_server::StaticHosting;

/// Resolve a Markdown link target to a file path (`base` = the folder of that `.md` file).
/// URLs (with a scheme such as `https:`), in-page anchors (`#…`), and empty targets return `None`. Drop `?` / `#` and beyond,
/// and decode escapes such as `%20`.
pub(crate) fn resolve_link_path(base: Option<&Path>, destination: &str) -> Option<PathBuf> {
    let destination = destination.trim();
    let without_suffix = destination
        .split(['#', '?'])
        .next()
        .unwrap_or_default()
        .trim();
    if without_suffix.is_empty() || has_scheme(without_suffix) {
        return None;
    }
    let decoded = percent_decode(without_suffix).unwrap_or_else(|| without_suffix.to_string());
    let path = PathBuf::from(&decoded);
    if path.is_absolute() {
        return Some(path);
    }
    base.map(|base| base.join(path))
}

/// Keep attachment chip names short (element descriptions can be long).
fn truncate_chip(label: &str) -> String {
    const MAX_CHARS: usize = 36;
    if label.chars().count() <= MAX_CHARS {
        return label.to_string();
    }
    let mut cut: String = label.chars().take(MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Whether the string has a scheme such as `mailto:` / `https:` (a Windows drive `C:\` is not treated as a scheme).
fn has_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once(':') else {
        return false;
    };
    scheme.len() > 1
        && scheme
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character))
}

/// Decode `%XX`. Invalid escapes or results that are not valid UTF-8 return `None` (the caller uses the original text).
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

impl Workspace {
    /// Open a URL that came from a project (session).
    pub(crate) fn open_url_from_session(
        &mut self,
        _session_index: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        self.open_url(url, cx);
    }

    /// Open a URL (the only entry point). localhost URLs go to a Web tab, everything else to the default browser.
    ///
    /// It does not take a Window, so it can be called directly from event subscribers without a Window (agent panel, terminal).
    /// The Web tab itself is opened in the next effect cycle (`process_pending_shell_effects`).
    pub(crate) fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(url) = localhost::normalize(url) {
            self.pending_web_url = Some(url);
            cx.notify();
            return;
        }
        if let Err(error) = crate::crash::open_url(url) {
            eprintln!("could not open URL: {error:#}");
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => url).into(),
                color,
                cx,
            );
        }
    }

    /// Open a Web tab (switch to the existing tab if the same URL is already open). This is an interactive entry, so collapse the settings home,
    /// full-screen AI, and Fleet, bringing the editor area to the front (Fleet has no surface for Web tabs).
    pub(crate) fn open_web_tab(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        if self.chrome.fleet_mode {
            self.chrome.fleet_mode = false;
        }
        self.select_surface(SurfaceSelection::Editor);
        self.show_web_tab(url, window, cx);
    }

    /// Show a Web tab (switch to it if present, otherwise append it and make it active). Does not change the mode
    /// (tab restoration at startup and on rail switches also goes through here).
    pub(crate) fn show_web_tab(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = web_tab_key(&url);
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == key) {
            self.select_tab(index, window, cx);
            return;
        }
        let theme = self.theme.clone();
        let view = cx.new(|cx| WebPreviewView::new(&url, theme, cx));
        self.push_web_view(key, view, window, cx);
    }

    /// Open an HTML file in a Web tab via **built-in hosting** (Design Mode is available). This is an interactive entry,
    /// from the HTML preview toolbar, the Explorer context menu, or the palette. Like [`Self::open_web_tab`],
    /// it brings the editor area to the front.
    pub(crate) fn open_static_web_tab(
        &mut self,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(refusal) = self.static_serving_refusal() {
            let color = self.accent();
            self.push_toast(refusal.into(), color, cx);
            return;
        }
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        if self.chrome.fleet_mode {
            self.chrome.fleet_mode = false;
        }
        self.select_surface(SurfaceSelection::Editor);
        self.show_static_web_tab(file, window, cx);
    }

    /// Reason why built-in hosting is unavailable (`None` if it can be hosted).
    ///
    /// - Environments without WebView (Linux)
    /// - Chat: Chat HTML is written by an agent, so it is shown confined as an artifact (`sandbox`).
    ///   Hosting it would allow outbound communication and access to other files in the folder.
    fn static_serving_refusal(&self) -> Option<String> {
        // On systems without WebView (Linux), hosting alone would have nothing to display.
        if !webview_view::is_supported() {
            return Some(i18n::t!("webtab.unsupported"));
        }
        if self.chat_mode() {
            return Some(i18n::t!("webtab.static_chat"));
        }
        None
    }

    /// Show a Web tab hosted internally (switch to the tab for the same file if present; otherwise host the file folder and append
    /// a tab). Does not change the mode (startup restoration also goes through here).
    pub(crate) fn show_static_web_tab(
        &mut self,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(refusal) = self.static_serving_refusal() {
            let color = self.accent();
            self.push_toast(refusal.into(), color, cx);
            return;
        }
        let Some(key) = static_tab_key(&file) else {
            return;
        };
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == key) {
            self.select_tab(index, window, cx);
            return;
        }
        // Do not open missing (deleted) files (and do not start hosting).
        let folder = file.parent().filter(|_| file.is_file());
        let Some(folder) = folder else {
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => file.display()).into(),
                color,
                cx,
            );
            return;
        };
        let mount = match cx.default_global::<StaticHosting>().mount(folder) {
            Ok(mount) => mount,
            Err(error) => {
                eprintln!("could not start built-in hosting: {error}");
                let color = self.accent();
                self.push_toast(
                    i18n::t!("webtab.static_failed", "error" => error).into(),
                    color,
                    cx,
                );
                return;
            }
        };
        // The file may disappear after the check. The handle is dropped here (hosting stops if nothing else uses it).
        let Some(url) = mount.url_for(&file) else {
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => file.display()).into(),
                color,
                cx,
            );
            return;
        };
        let theme = self.theme.clone();
        let view = cx.new(|cx| WebPreviewView::new_static(file, mount, &url, theme, cx));
        self.push_web_view(key, view, window, cx);
    }

    /// Palette command "Preview: Open HTML in Web Tab". Opens the active tab HTML file.
    pub(crate) fn open_html_in_web_tab(
        &mut self,
        _: &OpenHtmlInWebTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = self.active_editor().and_then(|editor| {
            let path = editor.read(cx).buffer().path()?;
            (lang::language_for_path(path) == Some(lang::LanguageId::Html))
                .then(|| path.to_path_buf())
        });
        match file {
            Some(file) => self.open_static_web_tab(file, window, cx),
            None => {
                let color = self.accent();
                self.push_toast(i18n::t!("webtab.static_needs_html").into(), color, cx);
            }
        }
    }

    /// Something changed in a folder hosted internally (via the existing file watcher, events already coalesced): reload that Web tab.
    /// Do not inject a live-reload script into the page (reload from the Rust side).
    /// Names beginning with `.` (such as `.git`) are not hosted and are ignored.
    pub(crate) fn reload_static_web_tabs(
        &mut self,
        session_index: usize,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.project_sessions.sessions.get(session_index) else {
            return;
        };
        // A path within the hosted folder that does not pass through a name starting with `.` (the folder itself may be
        // under a hidden folder; comparison is relative to the hosted folder).
        let served = |path: &Path, root: &Path| {
            path.strip_prefix(root).is_ok_and(|relative| {
                !relative
                    .components()
                    .any(|component| component.as_os_str().to_string_lossy().starts_with('.'))
            })
        };
        let stale: Vec<Entity<WebPreviewView>> = session
            .tabs
            .iter()
            .filter_map(|tab| tab.web())
            .filter(|view| {
                let roots = view.read(cx).static_roots();
                paths
                    .iter()
                    .any(|path| roots.iter().any(|root| served(path, root)))
            })
            .cloned()
            .collect();
        for view in stale {
            view.update(cx, |view, cx| view.reload(cx));
        }
    }

    /// Append a Web tab view to the end of the tab list and make it active (shared by localhost and built-in hosting).
    fn push_web_view(
        &mut self,
        key: PathBuf,
        view: Entity<WebPreviewView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        let evict_minutes = settings::get(cx).html_preview_evict_minutes;
        view.update(cx, |view, cx| view.set_evict_minutes(evict_minutes, cx));
        // Redraw the tab title when the page title or loading state changes.
        let observation = cx.observe(&view, |_, _, cx| cx.notify());
        let events = cx.subscribe_in(&view, window, Self::on_web_preview_event);
        self.tabs.push(EditorTab {
            path: key,
            content: TabContent::Web {
                view: view.clone(),
                _observation: observation,
                _events: events,
            },
            transient: false,
            pinned: false,
            preview: false,
        });
        self.active_tab = self.tabs.len() - 1;
        self.select_surface(SurfaceSelection::Editor);
        let handle = view.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        // The WebView is created on first draw and takes OS keyboard focus at that time.
        view.update(cx, |view, cx| view.set_surface_active(true, true, cx));
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    /// Start / stop Design Mode (⌘⇧D, palette). Shows a notice if the active tab is not a Web tab.
    pub(crate) fn toggle_design_mode(
        &mut self,
        _: &ToggleDesignMode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self
            .tabs
            .get(self.active_tab)
            .and_then(|tab| tab.web().cloned())
        else {
            let color = self.accent();
            self.push_toast(i18n::t!("design.needs_web_tab").into(), color, cx);
            return;
        };
        let toggled = view.update(cx, |view, cx| view.toggle_design(cx));
        if !toggled {
            let color = self.accent();
            self.push_toast(i18n::t!("design.not_ready").into(), color, cx);
        }
    }

    /// Open / close Web Inspector (toolbar `</>` or palette "Preview: Open Web Inspector /
    /// Close"). Shows a notice if the active tab is not a Web tab. On macOS it opens in a separate window rather than inside the WebView
    /// (so it does not cover mycoder UI; see the Web Inspector note in `webview_view`).
    pub(crate) fn toggle_web_inspector(
        &mut self,
        _: &ToggleWebInspector,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.active_web_view(cx) else {
            let color = self.accent();
            self.push_toast(i18n::t!("webtab.devtools_needs_web_tab").into(), color, cx);
            return;
        };
        view.update(cx, |view, cx| view.toggle_devtools(cx));
    }

    /// Design Mode notification. At the moment an element is picked (`PickStarted`), record the active thread of the session
    /// containing that Web tab as the recipient; when capture finishes (`ElementPicked`), add the clipped image and a description
    /// to the composer of **that recorded recipient** (chip name is the element description). **Do not send**.
    /// After picking, focus the composer so the user can continue typing instructions.
    ///
    /// If the thread was switched during capture, do not add to the current thread (R05, never put it in another conversation).
    pub(crate) fn on_web_preview_event(
        &mut self,
        view: &Entity<WebPreviewView>,
        event: &WebPreviewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (capture, png, finished, target) = match event {
            WebPreviewEvent::PickStarted { serial } => {
                let Some(panel) = self.panel_for_web_view(view) else {
                    return;
                };
                let thread_id = {
                    let panel = panel.read(cx);
                    panel.thread_id(panel.active_thread())
                };
                if let Some(thread_id) = thread_id {
                    let target = PickTarget {
                        panel: panel.downgrade(),
                        thread_id,
                    };
                    let serial = *serial;
                    view.update(cx, |view, _| view.remember_pick_target(serial, target));
                }
                return;
            }
            WebPreviewEvent::PickDropped => return,
            WebPreviewEvent::ElementPicked {
                capture,
                png,
                finished,
                target,
            } => (capture, png, finished, target),
        };
        let Some(target) = target else {
            return;
        };
        let Some(panel) = target.panel.upgrade() else {
            return;
        };
        let (still_active, thread_name) = {
            let panel = panel.read(cx);
            let active = panel.thread_id(panel.active_thread());
            let name = panel
                .thread_position(&target.thread_id)
                .and_then(|index| panel.statuses().into_iter().nth(index))
                .map(|status| status.name);
            (active.as_ref() == Some(&target.thread_id), name)
        };
        if !still_active {
            let color = self.accent();
            let message = match thread_name {
                Some(name) => i18n::t!("design.target_moved", "thread" => name),
                None => i18n::t!("design.target_gone"),
            };
            self.push_toast(message.into(), color, cx);
            return;
        }
        let text = webview_view::design::format_for_prompt(capture);
        let chip = SharedString::from(format!(
            "◎ {}",
            truncate_chip(&webview_view::design::element_label(capture))
        ));
        let attached = panel.update(cx, |panel, cx| {
            let attached = png.as_ref().is_some_and(|png| {
                panel.attach_labeled_image(
                    &editor_view::PastedImage {
                        format: gpui::ImageFormat::Png,
                        bytes: png.clone(),
                    },
                    chip,
                    cx,
                )
            });
            panel.append_to_composer(&text, cx);
            attached
        });
        if !attached {
            let color = self.accent();
            self.push_toast(i18n::t!("design.capture_failed").into(), color, cx);
        }
        if !self.chat_mode() {
        }
        if *finished {
            self.select_surface(SurfaceSelection::Agent);
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        }
        cx.notify();
    }

    /// The Agent panel of the session (project / Chat) containing a Web tab.
    fn panel_for_web_view(&self, view: &Entity<WebPreviewView>) -> Option<Entity<AgentPanel>> {
        self.project_sessions
            .sessions
            .iter()
            .chain(self.project_sessions.chat.iter())
            .find(|session| session.tabs.iter().any(|tab| tab.web() == Some(view)))
            .map(|session| session.agent_panel.clone())
    }

    /// Palette command "Preview: Open localhost…". Enter a port number or a localhost URL in the input field
    /// (nothing else is allowed; this is not a field for opening arbitrary URLs).
    pub(crate) fn open_localhost_preview(
        &mut self,
        _: &OpenLocalhostPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_picker(
            PickerMode::PreviewUrl,
            i18n::t!("webtab.picker_placeholder"),
            Vec::new(),
            window,
            cx,
        );
        if let Some(picker) = self.overlays.picker.clone() {
            picker.update(cx, |picker, cx| {
                picker.set_query_action(0, i18n::t!("webtab.picker_action"), cx)
            });
        }
    }

    /// The palette input was committed (`on_picker_event`).
    pub(crate) fn confirm_localhost_input(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match localhost::parse_input(input) {
            Some(url) => self.open_web_tab(url, window, cx),
            None => {
                let color = self.accent();
                self.push_toast(
                    i18n::t!("webtab.invalid_url", "input" => input.trim()).into(),
                    color,
                    cx,
                );
            }
        }
    }

    /// Open a link from a Markdown preview. URLs go through [`Self::open_url`]; file links open that file
    /// (`.md` files stay in preview). In-page anchors and unknown schemes do nothing.
    pub(crate) fn on_preview_link(
        &mut self,
        editor: &Entity<EditorView>,
        event: &editor_view::PreviewLinkClicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let destination = event.destination.trim();
        if destination.starts_with("http://") || destination.starts_with("https://") {
            let session_index = self.project_sessions.active;
            self.open_url_from_session(session_index, destination, cx);
            return;
        }
        let base = editor
            .read(cx)
            .buffer()
            .path()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let Some(path) = resolve_link_path(base.as_deref(), destination) else {
            return;
        };
        // Do not silently drop a link that cannot be found; report that it could not be opened.
        if !path.is_file() {
            let color = self.accent();
            self.push_toast(
                i18n::t!("link.open_failed", "target" => path.display().to_string()).into(),
                color,
                cx,
            );
            return;
        }
        self.record_nav_position(cx);
        if lang::language_for_path(&path) == Some(lang::LanguageId::Markdown) {
            self.open_file_then(path, window, cx, |editor, cx| {
                editor.set_rendered_markdown(true, cx)
            });
        } else {
            self.open_file(path, window, cx);
        }
    }

    /// Dev only: verify Web tabs (`MYCODER_WEB_PREVIEW_PROBE`, commands separated by `;` and run in order).
    ///
    /// `open:<url>` = same entry as open_url / `open-html:<path>` = open an HTML file in a Web tab using built-in hosting
    /// (same entry as the toolbar and context menu) / `open-file:<path>` / `html-preview` /
    /// `explorer-menu:<path>` / `close-tab` / `palette:<input>` = same entry as committing the palette /
    /// `picker:<input>` = open the input field and type text (without committing) /
    /// `viewport:<full|width>` / `zoom:<+|-|0>` / `reload` / `eval:<expr>` = evaluate an expression in the page and print the result to stderr /
    /// `menu` = tab context menu / `overlay` = ⌘⇧P (WebView is hidden while an overlay is open) /
    /// `close-overlay` / `devtools` = toggle Web Inspector like `</>` /
    /// `no-native` = stop creating native WebViews from now on (used when capturing the lit `devtools` state without showing a real Inspector
    /// window; place before the first `open`) /
    /// `state` = print the tab list and WebView state to stderr.
    #[cfg(debug_assertions)]
    pub fn debug_web_preview_probe(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, argument) = command.split_once(':').unwrap_or((command, ""));
        let active_web = self
            .tabs
            .get(self.active_tab)
            .and_then(|tab| tab.web().cloned());
        match name {
            "open" => self.open_url(argument, cx),
            "open-html" => self.open_static_web_tab(PathBuf::from(argument), window, cx),
            // Verify the appearance of HTML entry points: `open-file:<path>` = open in the editor / `html-preview` = show the active
            // .html in the ⌘⇧V preview / `explorer-menu:<path>` = context menu for that file.
            "open-file" => self.open_file(PathBuf::from(argument), window, cx),
            // `close-tab` = close the active tab (check whether built-in hosting stops).
            "close-tab" => {
                let index = self.active_tab;
                self.close_tab_at(index, window, cx);
            }
            "html-preview" => self.debug_html_preview(cx),
            "explorer-menu" => self.show_context_menu(
                PathBuf::from(argument),
                false,
                point(px(150.), px(120.)),
                cx,
            ),
            "palette" => self.confirm_localhost_input(argument, window, cx),
            // Capture the input field open with text entered (without committing).
            "picker" => {
                self.open_localhost_preview(&OpenLocalhostPreview, window, cx);
                self.set_picker_query(argument, cx);
            }
            "viewport" => {
                if let Some(web) = active_web {
                    let viewport = match argument.parse::<u32>() {
                        Ok(width) => web_preview_view::Viewport::Width(width),
                        Err(_) => web_preview_view::Viewport::Full,
                    };
                    web.update(cx, |web, cx| web.set_viewport(viewport, cx));
                }
            }
            "zoom" => {
                if let Some(web) = active_web {
                    let direction = match argument {
                        "+" => 1,
                        "-" => -1,
                        _ => 0,
                    };
                    web.update(cx, |web, cx| web.step_zoom(direction, cx));
                }
            }
            "reload" => {
                if let Some(web) = active_web {
                    web.update(cx, |web, cx| web.reload(cx));
                }
            }
            "eval" => {
                if let Some(web) = active_web {
                    web.read(cx)
                        .debug_evaluate(argument.to_string(), argument, cx);
                }
            }
            // Design Mode (`design` = start / stop, `design-hover:<css>` / `design-pick:<css>` /
            // `design-pick-multi:<css>` = go through the same path as a real click via the page debug hook,
            // `snapshot-view:<path>` = capture the entire visible area).
            "design" => self.toggle_design_mode(&ToggleDesignMode, window, cx),
            "design-hover" | "design-pick" | "design-pick-multi" => {
                if let Some(web) = active_web {
                    let action = name.trim_start_matches("design-");
                    web.read(cx).debug_design(action, argument, cx);
                }
            }
            "snapshot-view" => {
                if let Some(web) = active_web {
                    web.read(cx)
                        .debug_snapshot_view(PathBuf::from(argument), cx);
                }
            }
            "menu" => {
                let index = self.active_tab;
                self.open_tab_menu(index, point(px(520.), px(76.)), cx);
            }
            "overlay" => self.open_command_palette(&CommandPalette, window, cx),
            "close-overlay" => self.close_picker(window, cx),
            "devtools" => self.toggle_web_inspector(&ToggleWebInspector, window, cx),
            // The same needle as the test window (stops only creation). Even offscreen capture opens a real Inspector window,
            // so use this to avoid creating the WebView at all when capturing the lit state.
            "no-native" => webview_view::disable_native_webviews_for_tests(),
            "state" => {
                let tabs: Vec<String> = self
                    .tabs
                    .iter()
                    .map(|tab| tab.path.to_string_lossy().to_string())
                    .collect();
                let web = active_web.map(|web| {
                    let web = web.read(cx);
                    (
                        web.url().to_string(),
                        web.current_url(cx),
                        web.tab_label(cx),
                        web.is_designing(),
                        web.is_devtools_open(cx),
                        web.static_file().map(Path::to_path_buf),
                    )
                });
                eprintln!(
                    "WEB_PREVIEW_PROBE state: tabs={tabs:?} active={} web={web:?} fleet={} open_files={:?} static_server={}",
                    self.active_tab,
                    self.chrome.fleet_mode,
                    self.active_slot().map(|slot| slot.open_files.clone()),
                    cx.try_global::<StaticHosting>()
                        .is_some_and(StaticHosting::is_running)
                );
            }
            other => eprintln!("WEB_PREVIEW_PROBE: unknown command {other}"),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        project: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str, cx: &mut gpui::TestAppContext) -> Fixture {
            let root =
                std::env::temp_dir().join(format!("mycoder_web_tab_{tag}_{}", std::process::id()));
            let project = root.join("site");
            if root.exists() {
                std::fs::remove_dir_all(&root).expect("can remove leftovers from a previous run");
            }
            std::fs::create_dir_all(&project).expect("can create the temp folder");
            // Use an extension with no language server (an LSP running on another thread would make the test non-deterministic).
            std::fs::write(project.join("a.txt"), "a\n").expect("writable");
            std::fs::write(project.join("b.txt"), "b\n").expect("writable");
            let settings_path = root.join("settings.json");
            std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("writable");
            cx.update(|cx| settings::init(Some(settings_path), None, cx));
            // Test windows have no raw window handle, so wire things up without creating a native child view.
            ::webview_view::disable_native_webviews_for_tests();
            Fixture { root, project }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.root) {
                eprintln!("could not remove the temp folder: {error}");
            }
        }
    }

    fn stop_watchers(workspace: &mut Workspace) {
        for session in workspace.project_sessions.sessions.iter_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    }

    /// Web tabs are stored as URLs in a window session `open_files` and return to the **same position** after restart.
    /// Out-of-scope URLs (smuggled into the saved format) are not opened as Web tabs.
    #[gpui::test]
    fn web_tabs_come_back_after_a_restart_in_their_place(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("restore", cx);
        let (file_a, file_b) = (fixture.project.join("a.txt"), fixture.project.join("b.txt"));
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            let restored = RestoredTabs {
                files: vec![
                    file_a.clone(),
                    PathBuf::from("http://localhost:5173/"),
                    PathBuf::from("https://example.com/"),
                    file_b.clone(),
                ],
                active: 1,
                pinned: Vec::new(),
            };
            workspace.restore_open_file(&[restored], window, cx);
            let paths: Vec<PathBuf> = workspace.tabs.iter().map(|tab| tab.path.clone()).collect();
            assert_eq!(
                paths,
                vec![
                    file_a.clone(),
                    PathBuf::from("http://localhost:5173/"),
                    file_b.clone()
                ],
                "localhost Web tabs return in the same order; external URLs are not opened"
            );
            assert!(
                workspace.tabs[1].web().is_some(),
                "a URL key becomes a Web tab"
            );
            assert_eq!(workspace.active_tab, 1, "active tab is also restored");
            assert_eq!(
                workspace.persisted_state().projects[0].open_files,
                paths,
                "saved as URLs in the same order (the saved format is unchanged)"
            );
            stop_watchers(workspace);
        });
    }

    /// Put HTML to be hosted internally in the fixture project (`index.html` + `style.css`).
    fn write_site(project: &Path) -> PathBuf {
        let site = project.join("public");
        std::fs::create_dir_all(&site).expect("can create the folder");
        std::fs::write(
            site.join("index.html"),
            "<!doctype html><link rel=stylesheet href=style.css><h1>static</h1>",
        )
        .expect("writable");
        std::fs::write(site.join("style.css"), "h1 { color: red }").expect("writable");
        site.join("index.html")
    }

    fn hosting_is_running(cx: &mut gpui::VisualTestContext) -> bool {
        cx.update(|_window, cx| {
            cx.try_global::<StaticHosting>()
                .is_some_and(StaticHosting::is_running)
        })
    }

    /// GET with raw HTTP/1.1 and return the body (checks that hosting really serves files).
    fn http_get(url: &str) -> String {
        use std::io::{Read as _, Write as _};
        let rest = url.strip_prefix("http://").expect("http URL");
        let (host, path) = rest.split_once('/').expect("has a path");
        let mut stream = std::net::TcpStream::connect(host).expect("connects");
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").expect("sends");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("reads");
        response
    }

    /// HTML files open in a Web tab via built-in hosting: the key is the file `file://`, content is served from a 127.0.0.1
    /// URL with a token, and the same file returns to the same tab. Closing the tab stops hosting.
    #[gpui::test]
    fn html_files_open_in_a_web_tab_through_the_built_in_server(cx: &mut gpui::TestAppContext) {
        // Web tabs are unsupported on Linux (wry removed, `is_supported()` = false; WebKitGTK may be evaluated later). Skip verification on systems where it is available.
        if !webview_view::is_supported() {
            return;
        }

        let fixture = Fixture::new("static_open", cx);
        let file = write_site(&fixture.project);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        assert!(!hosting_is_running(cx), "hosting does not start until used");
        let (view, url) = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_static_web_tab(file.clone(), window, cx);
            workspace.open_static_web_tab(file.clone(), window, cx);
            assert_eq!(workspace.tabs.len(), 1, "the same file returns to the same tab");
            let key = static_tab_key(&file).expect("key");
            assert_eq!(workspace.tabs[0].path, key);
            assert!(key.to_string_lossy().starts_with("file://"), "{key:?}");
            assert_eq!(
                workspace.persisted_state().projects[0].open_files,
                vec![key],
                "the saved key is the file (port and token change each launch)"
            );
            let view = workspace.tabs[0].web().cloned().expect("Web tab");
            let url = view.read(cx).url().to_string();
            assert_eq!(view.read(cx).static_file(), Some(file.as_path()));
            (view, url)
        });
        assert!(hosting_is_running(cx));
        assert!(url.starts_with("http://127.0.0.1:"), "{url}");
        assert!(url.ends_with("/index.html"), "{url}");
        assert!(
            webview_view::localhost::is_allowed(&url),
            "URL within the Web tab scope"
        );
        let response = http_get(&url);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("<h1>static</h1>"), "{response}");
        assert_eq!(
            view.read_with(cx, |view, cx| view.tab_label(cx)),
            "public/index.html",
            "short form without token until the title appears"
        );
        drop(view);

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_tab_at(0, window, cx);
        });
        cx.run_until_parked();
        assert!(
            !hosting_is_running(cx),
            "hosting stops when no Web tab uses it"
        );
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// An element picked on an internally hosted page enters the composer as a file path, not a token URL
    /// (a URL that changes each launch is meaningless to the AI; the file is what needs fixing).
    #[gpui::test]
    fn a_static_page_is_named_by_its_file_in_the_prompt(cx: &mut gpui::TestAppContext) {
        // Web tabs are unsupported on Linux (wry removed, `is_supported()` = false; WebKitGTK may be evaluated later). Skip verification on systems where it is available.
        if !webview_view::is_supported() {
            return;
        }

        let fixture = Fixture::new("static_prompt", cx);
        let file = write_site(&fixture.project);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let panel = workspace.update(cx, |workspace, _cx| workspace.agent_panel.clone());
        let (view, url) = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_static_web_tab(file.clone(), window, cx);
            let view = workspace.tabs[0].web().cloned().expect("Web tab");
            let url = view.read(cx).url().to_string();
            (view, url)
        });
        let mut capture = sample_capture("h1", "static");
        capture.page.url = url.clone();
        // Picked (recipient recorded) → capture finished (test windows cannot capture a clipping).
        let start = view.update(cx, |view, cx| {
            view.force_design_for_test();
            view.begin_pick(cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.finish_pick(
                start,
                Box::new(capture),
                false,
                Err("test windows cannot capture".into()),
                cx,
            )
        });
        cx.run_until_parked();
        let text = panel.read_with(cx, |panel, cx| panel.composer_text(cx));
        assert!(text.contains(&file.display().to_string()), "{text}");
        assert!(!text.contains(&url), "do not include a token URL: {text}");
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// Internally hosted Web tabs also return to the same position after restart (re-hosted from the key file). Deleted files are not restored.
    #[gpui::test]
    fn static_web_tabs_come_back_after_a_restart(cx: &mut gpui::TestAppContext) {
        // Web tabs are unsupported on Linux (wry removed, `is_supported()` = false; WebKitGTK may be evaluated later). Skip verification on systems where it is available.
        if !webview_view::is_supported() {
            return;
        }

        let fixture = Fixture::new("static_restore", cx);
        let file = write_site(&fixture.project);
        let file_a = fixture.project.join("a.txt");
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            let key = static_tab_key(&file).expect("key");
            let gone = static_tab_key(&fixture.project.join("gone.html")).expect("key");
            let restored = RestoredTabs {
                files: vec![file_a.clone(), key.clone(), gone],
                active: 1,
                pinned: Vec::new(),
            };
            workspace.restore_open_file(&[restored], window, cx);
            let paths: Vec<PathBuf> = workspace.tabs.iter().map(|tab| tab.path.clone()).collect();
            assert_eq!(paths, vec![file_a.clone(), key]);
            let view = workspace.tabs[1].web().cloned().expect("restored as a Web tab");
            assert_eq!(view.read(cx).static_file(), Some(file.as_path()));
            assert_eq!(workspace.active_tab, 1);
            stop_watchers(workspace);
        });
        assert!(hosting_is_running(cx));
    }

    /// When a file in the hosted folder changes (existing file watcher), reload that Web tab.
    /// Do not reload for changes outside the folder or in `.git`.
    #[gpui::test]
    fn changes_in_the_served_folder_reload_the_web_tab(cx: &mut gpui::TestAppContext) {
        // Web tabs are unsupported on Linux (wry removed, `is_supported()` = false; WebKitGTK may be evaluated later). Skip verification on systems where it is available.
        if !webview_view::is_supported() {
            return;
        }

        let fixture = Fixture::new("static_watch", cx);
        let file = write_site(&fixture.project);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_static_web_tab(file.clone(), window, cx);
            workspace.tabs[0].web().cloned().expect("Web tab")
        });
        let site = file.parent().expect("folder").to_path_buf();
        workspace.update(cx, |workspace, cx| {
            workspace.handle_watch_events(
                0,
                vec![
                    fixture.project.join("a.txt"),
                    fixture.project.join(".git/index"),
                    site.join(".cache/state.json"),
                ],
                cx,
            );
        });
        assert_eq!(view.read_with(cx, |view, _cx| view.reload_requests()), 0);
        workspace.update(cx, |workspace, cx| {
            workspace.handle_watch_events(
                0,
                vec![site.join("style.css"), site.join("index.html")],
                cx,
            );
        });
        assert_eq!(
            view.read_with(cx, |view, _cx| view.reload_requests()),
            1,
            "reloads once for coalesced events"
        );
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// Opening a URL from a transcript etc. turns localhost URLs into Web tabs, without duplicating the same URL.
    /// Hide the WebView while an overlay is open (returning keys to GPUI) and restore it when closed.
    #[gpui::test]
    fn localhost_urls_open_one_web_tab_that_steps_aside_for_overlays(
        cx: &mut gpui::TestAppContext,
    ) {
        // Web tabs are unsupported on Linux (wry removed, `is_supported()` = false; WebKitGTK may be evaluated later). Skip verification on systems where it is available.
        if !webview_view::is_supported() {
            return;
        }

        let fixture = Fixture::new("open", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://127.0.0.1:3000", cx);
            workspace.process_pending_shell_effects(window, cx);
            workspace.open_url("http://127.0.0.1:3000/", cx);
            workspace.process_pending_shell_effects(window, cx);
            assert_eq!(workspace.tabs.len(), 1, "the same URL returns to the same tab");
            let tab = &workspace.tabs[0];
            assert_eq!(tab.path, PathBuf::from("http://127.0.0.1:3000/"));
            assert!(
                workspace.active_editor().is_none(),
                "Web tabs have no buffer"
            );
            tab.web().cloned().expect("Web tab opens")
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, cx| view.is_surface_active(cx)));
        assert!(
            view.read_with(cx, |view, cx| view.wants_key_focus(cx)),
            "an open Web tab passes keys to the WebView"
        );

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_command_palette(&CommandPalette, window, cx);
        });
        cx.run_until_parked();
        assert!(
            !view.read_with(cx, |view, cx| view.is_surface_active(cx)),
            "leaving the WebView visible during an overlay would cover the palette"
        );
        assert!(!view.read_with(cx, |view, cx| view.wants_key_focus(cx)));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_picker(window, cx);
        });
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, cx| view.is_surface_active(cx)),
            "restored when closed"
        );
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// An element picked in Design Mode is added to the composer of the active thread of the project containing that Web tab
    /// (not sent). With no clipping, add only text and report that capture failed.
    #[gpui::test]
    fn picked_elements_land_in_the_composer_of_the_tab_session(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("design", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let capture: webview_view::design::ElementCapture = serde_json::from_value(serde_json::json!({
            "page": {"url": "http://localhost:5173/", "title": "App", "viewport_width": 800.0,
                     "viewport_height": 600.0, "device_pixel_ratio": 2.0},
            "element": {"tag": "button", "selector": "button#start", "path": "main > button#start",
                        "text": "Start", "nearby_text": [], "html": "<button id=\"start\">Start</button>",
                        "role": null, "accessible_name": null, "attributes": [],
                        "rect": {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0},
                        "styles": {}, "components": [], "source": null}
        }))
        .expect("as expected");
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            workspace.tabs[0].web().cloned().expect("Web tab")
        });
        // Picked (recipient recorded) → capture finished (clipping failed).
        let start = view.update(cx, |view, cx| {
            view.force_design_for_test();
            view.begin_pick(cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.finish_pick(
                start,
                Box::new(capture),
                false,
                Err("test windows cannot capture".into()),
                cx,
            )
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let text = workspace.agent_panel.read(cx).composer_text(cx);
            assert!(text.contains("button#start \"Start\""), "{text}");
            assert!(text.contains("```html"), "{text}");
            assert!(
                workspace.selected_surface().is_agent(),
                "select the Agents tab so the composer is visible"
            );
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.as_ref() == i18n::t!("design.capture_failed")),
                "report that there is no clipping"
            );
            stop_watchers(workspace);
        });
    }

    fn sample_capture(selector: &str, text: &str) -> webview_view::design::ElementCapture {
        serde_json::from_value(serde_json::json!({
            "page": {"url": "http://localhost:5173/", "title": "App", "viewport_width": 800.0,
                     "viewport_height": 600.0, "device_pixel_ratio": 2.0},
            "element": {"tag": "button", "selector": selector, "path": selector,
                        "text": text, "nearby_text": [], "html": "<button>x</button>",
                        "role": null, "accessible_name": null, "attributes": [],
                        "rect": {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0},
                        "styles": {}, "components": [], "source": null}
        }))
        .expect("as expected")
    }

    /// R05: the recipient is fixed at pick time. If the thread changes during capture, do not add to the current thread.
    /// Discard stale results after a reload, and do not stop a newly restarted Design with an old result.
    /// With multiple picks, add in pick order even if capture finishes in the reverse order.
    #[gpui::test]
    fn picked_elements_go_where_they_were_picked_and_in_order(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("design_target", cx);
        // Do not prewarm agents (creating a second thread must not start a child process).
        let settings_path = fixture.root.join("settings_no_prewarm.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("writable");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            workspace.tabs[0].web().cloned().expect("Web tab")
        });
        let panel = workspace.read_with(cx, |workspace, _| workspace.agent_panel.clone());
        let composer = |cx: &mut gpui::VisualTestContext| {
            panel.read_with(cx, |panel, cx| panel.composer_text(cx))
        };

        // ① Switch threads after picking → do not add (show a toast).
        let start = view.update(cx, |view, cx| {
            view.force_design_for_test();
            view.begin_pick(cx)
        });
        cx.run_until_parked();
        panel.update(cx, |panel, cx| {
            panel.new_thread_index(cx);
        });
        view.update(cx, |view, cx| {
            view.finish_pick(
                start,
                Box::new(sample_capture("button#moved", "Moved")),
                false,
                Err("cannot capture".into()),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(
            !composer(cx).contains("button#moved"),
            "do not add to another thread"
        );
        let toasts: Vec<String> = workspace.read_with(cx, |workspace, _| {
            workspace
                .notifications
                .toasts
                .iter()
                .map(|toast| toast.text.to_string())
                .collect()
        });
        assert!(
            toasts
                .iter()
                .any(|toast| toast.contains("wasn't attached")),
            "{toasts:?}"
        );

        // ② Discard old results after a reload.
        let start = view.update(cx, |view, cx| {
            view.force_design_for_test();
            view.begin_pick(cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.begin_navigation_for_test(cx);
            view.finish_pick(
                start,
                Box::new(sample_capture("button#stale", "Stale")),
                false,
                Err("cannot capture".into()),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(!composer(cx).contains("button#stale"), "element from an old page");

        // ③ If Design was restarted, an old capture result must not stop the new Design.
        let start = view.update(cx, |view, cx| {
            view.force_design_for_test();
            view.begin_pick(cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.force_design_for_test(); // restarted
            view.finish_pick(
                start,
                Box::new(sample_capture("button#old", "Old")),
                false,
                Err("cannot capture".into()),
                cx,
            );
            assert!(view.is_designing(), "new Design continues");
        });
        cx.run_until_parked();

        // ④ Pick two elements; even if the later one finishes first, add in pick order.
        let (first, second) = view.update(cx, |view, cx| {
            view.force_design_for_test();
            (view.begin_pick(cx), view.begin_pick(cx))
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.finish_pick(
                second,
                Box::new(sample_capture("button#second", "Second")),
                true,
                Err("cannot capture".into()),
                cx,
            );
            view.finish_pick(
                first,
                Box::new(sample_capture("button#first", "First")),
                true,
                Err("cannot capture".into()),
                cx,
            );
        });
        cx.run_until_parked();
        let text = composer(cx);
        let first_at = text.find("button#first").expect("first is added");
        let second_at = text.find("button#second").expect("second is added");
        assert!(first_at < second_at, "pick order: {text}");
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// Esc exits Design Mode even when keys are going to GPUI. ⌘⇧D with no Web tab only shows a notice.
    #[gpui::test]
    fn escape_leaves_design_and_design_needs_a_web_tab(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("escape", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.toggle_design_mode(&ToggleDesignMode, window, cx);
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.as_ref() == i18n::t!("design.needs_web_tab")),
                "show a notice if there is no Web tab"
            );
        });
        let view = workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            let view = workspace.tabs[0].web().cloned().expect("Web tab");
            view.update(cx, |view, _cx| view.force_design_for_test());
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            view
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _cx| view.is_designing()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(
            !view.read_with(cx, |view, _cx| view.is_designing()),
            "Esc exits Design"
        );
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// Toolbar `Design` goes through the same entry (action) as ⌘⇧D. If there is no WebView yet (test windows do not
    /// create a native WebView), do not start and show a notice instead.
    #[gpui::test]
    fn the_design_chip_goes_through_the_same_action(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("chip", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
        });
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("web-design")
            .expect("Design is drawn in the Web tab toolbar");
        cx.simulate_mouse_down(chip.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.as_ref() == i18n::t!("design.not_ready")),
                "without a WebView, show a notice instead of starting"
            );
            stop_watchers(workspace);
        });
    }

    /// Toolbar `</>` uses the same action as the palette to open / close Web Inspector. If the Web tab is not
    /// active, only show a notice.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_inspector_button_opens_and_closes_the_web_inspector(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("inspector_button", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            workspace.tabs[0].web().cloned().expect("Web tab")
        });
        cx.run_until_parked();
        let is_open = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| view.is_devtools_open(cx))
        };
        assert!(!is_open(cx));
        let button = cx
            .debug_bounds("web-devtools")
            .expect("`</>` is drawn in the Web tab toolbar");
        cx.simulate_mouse_down(button.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(is_open(cx), "opens when pressed");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_web_inspector(&ToggleWebInspector, window, cx);
        });
        cx.run_until_parked();
        assert!(!is_open(cx), "closes with the same palette action");

        // If a non-Web tab is active, only show a notice.
        let file = fixture.project.join("a.txt");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(file, window, cx);
            workspace.toggle_web_inspector(&ToggleWebInspector, window, cx);
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.as_ref() == i18n::t!("webtab.devtools_needs_web_tab")),
                "show a notice if there is no Web tab"
            );
            stop_watchers(workspace);
        });
        assert!(!is_open(cx), "does not open Inspector for a background Web tab");
    }

    /// Do not leave a Web Inspector (separate window) behind: close it when switching tabs or closing the Web tab. While an overlay
    /// (palette) hides the WebView, do not close it (it is a separate window and does not cover anything; it would be annoying if it vanished every time).
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_web_inspector_closes_when_its_tab_goes_away(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("inspector_tabs", cx);
        let project = fixture.project.clone();
        let file = fixture.project.join("a.txt");
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_file_sync(file, window, cx);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            assert_eq!(workspace.active_tab, 1, "Web tab comes to the front");
            workspace.tabs[1].web().cloned().expect("Web tab")
        });
        let is_open = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| view.is_devtools_open(cx))
        };
        view.update(cx, |view, cx| view.toggle_devtools(cx));
        cx.run_until_parked();
        assert!(is_open(cx));

        // ① Do not close while hidden by the palette.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_command_palette(&CommandPalette, window, cx);
        });
        cx.run_until_parked();
        assert!(
            !view.read_with(cx, |view, cx| view.is_surface_active(cx)),
            "WebView is hidden"
        );
        assert!(is_open(cx), "do not close Inspector during an overlay");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_picker(window, cx);
        });
        cx.run_until_parked();
        assert!(is_open(cx));

        // ② Closing when switching to another tab (do not reopen automatically on return).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select_tab(0, window, cx)
        });
        cx.run_until_parked();
        assert!(!is_open(cx), "closes when switching tabs");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select_tab(1, window, cx)
        });
        cx.run_until_parked();
        assert!(!is_open(cx));

        // ③ Closing when the Web tab closes (even if another owner holds the view).
        view.update(cx, |view, cx| view.toggle_devtools(cx));
        cx.run_until_parked();
        assert!(is_open(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_tab_at(1, window, cx);
            stop_watchers(workspace);
        });
        cx.run_until_parked();
        assert!(!is_open(cx), "closes when the tab closes");
    }

    /// Close Web Inspector when starting Design (Design does not use it). Esc with keys going to GPUI also
    /// closes it.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn design_and_escape_close_the_web_inspector(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("inspector_design", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        let view = workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.open_url("http://localhost:5173/", cx);
            workspace.process_pending_shell_effects(window, cx);
            workspace.tabs[0].web().cloned().expect("Web tab")
        });
        let is_open = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| view.is_devtools_open(cx))
        };
        view.update(cx, |view, cx| view.toggle_devtools(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_design_mode(&ToggleDesignMode, window, cx);
        });
        cx.run_until_parked();
        assert!(!is_open(cx), "closes when Design starts");

        view.update(cx, |view, cx| view.toggle_devtools(cx));
        workspace.update_in(cx, |_workspace, window, cx| {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert!(is_open(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!is_open(cx), "closes with Esc while the Web tab has keys");
        workspace.update_in(cx, |workspace, _window, _cx| stop_watchers(workspace));
    }

    /// The palette input only accepts localhost (never an arbitrary URL).
    #[gpui::test]
    fn the_palette_input_only_accepts_localhost(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new("palette", cx);
        let project = fixture.project.clone();
        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            stop_watchers(workspace);
            workspace.confirm_localhost_input("example.com", window, cx);
            assert!(workspace.tabs.is_empty(), "does not open external hosts");
            workspace.confirm_localhost_input("5173", window, cx);
            assert_eq!(
                workspace.tabs.first().map(|tab| tab.path.clone()),
                Some(PathBuf::from("http://localhost:5173/"))
            );
            stop_watchers(workspace);
        });
    }

    #[test]
    fn markdown_links_resolve_against_the_file_folder() {
        let base = Path::new("/work/project/docs");
        assert_eq!(
            resolve_link_path(Some(base), "guide.md"),
            Some(PathBuf::from("/work/project/docs/guide.md"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "../README.md#install"),
            Some(PathBuf::from("/work/project/docs/../README.md"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "my%20notes.md?raw=1"),
            Some(PathBuf::from("/work/project/docs/my notes.md"))
        );
        assert_eq!(
            resolve_link_path(Some(base), "/etc/hosts"),
            Some(PathBuf::from("/etc/hosts"))
        );
        // Relative links in an untitled buffer (no folder) are not resolved.
        assert_eq!(resolve_link_path(None, "guide.md"), None);
    }

    #[test]
    fn urls_and_anchors_are_not_files() {
        let base = Some(Path::new("/work"));
        for destination in [
            "",
            "#top",
            "https://example.com/",
            "mailto:someone@example.com",
            "javascript:alert(1)",
            "vscode://open",
        ] {
            assert_eq!(resolve_link_path(base, destination), None, "{destination}");
        }
        // A Windows drive is not a scheme.
        assert!(!has_scheme("C:\\work\\a.md"));
        assert!(has_scheme("mailto:someone@example.com"));
    }
}
