//! chat_view — the **Chat mode surface** (`docs/CHAT.md` §4.3 / `mock/chat.html`).
//!
//! Only the list is new; everything else arranges existing pieces:
//!
//! - Left = chat list (+ new chat, search, date groups)
//! - Center = `AgentPanel` (Chat mode). The transcript, composer, and approval cards are unchanged
//! - Right = **the existing editor area**. An artifact is a "file written into the chat folder" opened in a
//!   preview tab. If nothing is open the right side is closed and the conversation fills the center
//! - Right (another use) = **an Editor thread**. Pressing "Editor threads" below the list shows that project's
//!   `AgentPanel` on the right (follow progress, approve, and reply without leaving Chat)
//!   Operations that open files / diffs move to that project's Editor first.
//!
//! Chat does not belong to a project. So it is not a rail slot but kept as a single separate entry.
//! During Chat, `Workspace::active_session` returns it, so code that works with "the active session"
//! (tabs, previews, opening files) also works in Chat.

use super::system_notifications::AgentAlert;
use crate::workspace::*;
use chat_core::date::{Date, Recency};

/// Minimum width of the list. The width itself is shared with the left dock (`explorer_width`, drag the right edge, saved as window state).
const CHAT_SIDEBAR_MIN_WIDTH: f32 = 232.0;
/// Maximum width of the conversation column (so a line does not get too long when the right side is closed).
const CHAT_COLUMN_MAX_WIDTH: f32 = 860.0;

/// Right-click menu for a list row.
pub(crate) struct ChatMenuState {
    pub(crate) id: String,
    pub(crate) position: Point<gpui::Pixels>,
}

impl Workspace {
    pub(crate) fn chat_mode(&self) -> bool {
        self.project_sessions.chat_active
    }

    /// The Chat panel (`None` if Chat has never been opened).
    pub(crate) fn chat_panel(&self) -> Option<Entity<AgentPanel>> {
        self.project_sessions
            .chat
            .as_ref()
            .map(|session| session.agent_panel.clone())
    }

    /// Chat creates nothing until opened (neither agent nor panel nor session).
    fn ensure_chat_session(&mut self, cx: &mut Context<Self>) {
        if self.project_sessions.chat.is_some() {
            return;
        }
        let theme = self.theme.clone();
        let storage = self.persistence.storage.clone();
        let session = Self::create_chat_session(theme, storage, cx);
        let search = session.agent_panel.read(cx).chat_search_query().to_string();
        self.chrome.chat_search.update(cx, |editor, cx| {
            if editor.plain_text() != search {
                editor.set_plain_text(&search, cx);
            }
        });
        self.project_sessions.chat = Some(session);
        // Return to the last chat viewed (only if it is still in the list; otherwise stay on the new chat).
        if let (Some(id), Some(panel)) = (self.chrome.chat_restore.take(), self.chat_panel()) {
            panel.update(cx, |panel, cx| panel.open_chat(&id, cx));
        }
    }

    pub(crate) fn toggle_chat_mode(
        &mut self,
        _: &ToggleChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_chat_mode(!self.chat_mode(), window, cx);
    }

    /// Editor / Fleet ⇄ Chat. The three modes are exclusive; the only entry points are here and `toggle_fleet_mode`.
    pub(crate) fn set_chat_mode(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on == self.chat_mode() {
            return;
        }
        if on {
            // Write the project-side tab order back into its frame before switching (afterward "the active session"
            // points at Chat, so the write-back target would be wrong).
            self.sync_active_slot();
            self.ensure_chat_session(cx);
            self.chrome.fleet_mode = false;
            self.chrome.agent_full_screen = false;
            self.chrome.show_settings = false;
            self.project_sessions.chat_active = true;
            self.select_surface(SurfaceSelection::Agent); // ⌘W / thread navigation target is the conversation
            self.focus_chat_composer(window, cx);
        } else {
            self.project_sessions.chat_active = false;
            self.chrome.chat_peek = None;
            self.chrome.chat_peek_active = false;
            self.active_session_mut()
                .agent_panel
                .update(cx, |panel, cx| panel.parent_width_changed(cx));
            self.focus_session_surface(false, false, window, cx);
        }
        self.sync_agent_on_screen(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// Immediately after moving the panel to a different parent, recalculate width and reapply focus in the same
    /// transaction (same discipline as `toggle_agent_full_screen_state`; otherwise Workspace shortcuts die).
    fn focus_chat_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.chat_panel() else {
            return;
        };
        panel.update(cx, |panel, cx| panel.parent_width_changed(cx));
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
    }

    /// ⌘N (in Chat) / palette / the + in the list. If not in Chat, move to Chat first.
    pub(crate) fn new_chat(&mut self, _: &NewChat, window: &mut Window, cx: &mut Context<Self>) {
        self.set_chat_mode(true, window, cx);
        if let Some(panel) = self.chat_panel() {
            panel.update(cx, |panel, cx| panel.open_new_chat(cx));
        }
        self.focus_chat_composer(window, cx);
    }

    fn open_chat_row(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.chat_panel() {
            panel.update(cx, |panel, cx| panel.open_chat(id, cx));
        }
        self.chrome.chat_peek_active = false;
        self.focus_chat_composer(window, cx);
    }

    /// Open an Editor thread on Chat's right (`panel` = that project's Agent panel).
    /// The panel's active thread also changes, so it is still in front when you return to Editor.
    pub(crate) fn open_chat_peek(
        &mut self,
        panel: Entity<AgentPanel>,
        thread_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat_mode() || self.chat_peek_session(&panel).is_none() {
            return;
        }
        panel.update(cx, |panel, cx| {
            panel.focus_thread(thread_index, cx);
            panel.parent_width_changed(cx);
        });
        self.chrome.chat_peek = Some(panel.clone());
        self.chrome.chat_peek_active = true;
        self.sync_agent_on_screen(cx);
        // Focus right after the move is applied on the next frame (same discipline as `focus_chat_composer`).
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.notify();
    }

    /// Close the right-hand thread and return to the conversation.
    pub(crate) fn close_chat_peek(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.chrome.chat_peek.take() else {
            return;
        };
        self.chrome.chat_peek_active = false;
        panel.update(cx, |panel, cx| panel.parent_width_changed(cx));
        self.sync_agent_on_screen(cx);
        self.select_surface(SurfaceSelection::Agent);
        self.focus_chat_composer(window, cx);
        cx.notify();
    }

    /// Project of the right-hand thread (session index). `None` if the project was closed.
    pub(crate) fn chat_peek_session(&self, panel: &Entity<AgentPanel>) -> Option<usize> {
        self.project_sessions
            .sessions()
            .position(|session| session.fleet_agents.contains(panel))
    }

    /// Take the right-hand thread to that project's Editor (⤢ / "Open in Editor", opening files / diffs).
    pub(crate) fn hand_chat_peek_to_editor(
        &mut self,
        panel: Entity<AgentPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.chat_peek_session(&panel) else {
            return;
        };
        self.chrome.chat_peek = None;
        self.chrome.chat_peek_active = false;
        self.project_sessions.projects[index].session.agent_panel = panel.clone();
        // Leave Chat before switching (if it is the same project, just leave).
        self.set_chat_mode(false, window, cx);
        self.switch_project(index, window, cx);
        self.select_surface(SurfaceSelection::Agent);
        panel.update(cx, |panel, cx| panel.parent_width_changed(cx));
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.notify();
    }

    /// Pass search-field text to the panel (filtering and full-text search are the panel's and storage's job).
    pub(crate) fn sync_chat_search(&mut self, cx: &mut Context<Self>) {
        let query = self.chrome.chat_search.read(cx).plain_text();
        if let Some(panel) = self.chat_panel() {
            panel.update(cx, |panel, cx| panel.set_chat_search(query, cx));
        }
    }

    // ------------------------------------------------------------------
    // Events from the panel
    // ------------------------------------------------------------------

    /// Events from the Chat panel. Unlike a project session there is no TaskSpace or Captain, so the only ones
    /// handled are "open file", "show artifact", and "notify".
    pub(crate) fn on_chat_panel_event(
        &mut self,
        panel: &Entity<AgentPanel>,
        event: &agent_panel::PanelEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            agent_panel::PanelEvent::ChatRowsChanged => {
                self.chrome.chat_accent = self
                    .chat_panel()
                    .and_then(|panel| panel.read(cx).active_chat_color());
                self.sync_chat_artifact_tabs(cx);
                cx.notify();
            }
            agent_panel::PanelEvent::OpenPreviewRequest { path } => {
                self.queue_chat_preview(path.clone(), cx);
            }
            agent_panel::PanelEvent::OpenPathRequest { path, line, column } => {
                if self.chat_session().is_none() {
                    return;
                }
                if line.is_none() && chat_core::folder::is_previewable(path) {
                    self.queue_shell_effect(ShellEffect::Preview {
                        target: SessionTarget::Chat,
                        path: path.clone(),
                        keeps_focus: false,
                    });
                } else if path.is_dir() {
                    if let Err(error) = project::open_with_default_app_local(path) {
                        eprintln!("cannot open with default application: {error:#}");
                    }
                } else {
                    self.queue_shell_effect(ShellEffect::Navigation {
                        target: SessionTarget::Chat,
                        path: path.clone(),
                        line: line.unwrap_or(1).saturating_sub(1) as usize,
                        column: column.unwrap_or(1).saturating_sub(1) as usize,
                    });
                }
                cx.notify();
            }
            // Transcript URLs open in the default browser.
            agent_panel::PanelEvent::OpenUrlRequest { url } => {
                self.open_url(url, cx);
            }
            agent_panel::PanelEvent::OpenDiffRequest {
                title,
                old_text,
                new_text,
            } => {
                if let Some(diff_text) = project::unified_diff_texts(old_text, new_text, title) {
                    let mut buffer = Buffer::from_str(&diff_text);
                    buffer.set_read_only(true);
                    if self.chat_session().is_some() {
                        let title =
                            PathBuf::from(i18n::t!("difftab.proposal_title", "title" => title));
                        self.queue_shell_effect(ShellEffect::TransientTab {
                            target: SessionTarget::Chat,
                            title,
                            buffer: Box::new(buffer),
                        });
                    }
                    cx.notify();
                }
            }
            agent_panel::PanelEvent::FilesTouched { files, color } => {
                self.on_chat_files_touched(files, *color, cx);
            }
            agent_panel::PanelEvent::TurnEnded {
                thread,
                thread_id,
                color,
                summary,
                digest,
                outcome,
                muted,
            } => {
                // The screen makes it clear that the visible conversation ended. Notify only when in another mode.
                if !self.chat_mode() && !muted {
                    self.push_toast(
                        SharedString::from(format!("● {thread} — {summary}")),
                        *color,
                        cx,
                    );
                }
                let detail = digest.clone().unwrap_or_else(|| summary.clone());
                self.post_agent_notification(
                    AgentAlert::from_outcome(*outcome),
                    panel,
                    thread_id,
                    thread,
                    &i18n::t!("titlebar.chat"),
                    &detail,
                    *muted,
                    cx,
                );
                self.on_chat_turn_ended(cx);
                cx.notify();
            }
            agent_panel::PanelEvent::TurnFailed {
                thread,
                thread_id,
                color,
                message,
                muted,
            } => {
                if !self.chat_mode() && !muted {
                    self.push_toast(
                        SharedString::from(format!("● {thread} — {message}")),
                        *color,
                        cx,
                    );
                }
                self.post_agent_notification(
                    AgentAlert::Failed,
                    panel,
                    thread_id,
                    thread,
                    &i18n::t!("titlebar.chat"),
                    message,
                    *muted,
                    cx,
                );
            }
            agent_panel::PanelEvent::PermissionWaiting {
                thread,
                thread_id,
                color,
                title,
                muted,
                ..
            } => {
                if !self.chat_mode() && !muted {
                    self.push_toast(
                        SharedString::from(format!("◐ {thread} — {title}")),
                        *color,
                        cx,
                    );
                }
                self.post_agent_notification(
                    AgentAlert::Permission,
                    panel,
                    thread_id,
                    thread,
                    &i18n::t!("titlebar.chat"),
                    title,
                    *muted,
                    cx,
                );
            }
            agent_panel::PanelEvent::QuestionWaiting {
                thread,
                thread_id,
                color,
                message,
                muted,
                ..
            } => {
                if !self.chat_mode() && !muted {
                    self.push_toast(
                        SharedString::from(format!("◐ {thread} — {message}")),
                        *color,
                        cx,
                    );
                }
                self.post_agent_notification(
                    AgentAlert::Question,
                    panel,
                    thread_id,
                    thread,
                    &i18n::t!("titlebar.chat"),
                    message,
                    *muted,
                    cx,
                );
            }
            agent_panel::PanelEvent::SettingsSaveFailed { message } => {
                self.push_failure_toast(message.clone(), None, cx);
            }
            agent_panel::PanelEvent::SelectorChanged { selector, label } => {
                self.push_selector_changed_toast(selector.as_ref(), label.as_ref(), cx);
            }
            _ => {}
        }
    }

    /// Notice of files the agent will touch. **This event arrives before writing** (at permission-request time), so
    /// only remember them here; reload and display at turn end ([`Self::on_chat_turn_ended`]).
    fn on_chat_files_touched(&mut self, files: &[PathBuf], color: Hsla, cx: &mut Context<Self>) {
        let Some(chat) = self.project_sessions.chat.as_mut() else {
            return;
        };
        for file in files {
            chat.agent_touched.insert(file.clone(), color);
            if !self.chrome.chat_touched.contains(file) {
                self.chrome.chat_touched.push(file.clone());
            }
        }
        cx.notify();
    }

    /// A turn ended. Chat sessions have no file watcher, so files written during this turn are picked up here:
    /// open tabs are reloaded (**one reload per turn** for previews — reloading on every tool call would reset
    /// page state such as timers), and artifacts that are not open yet are shown on the right.
    ///
    fn on_chat_turn_ended(&mut self, cx: &mut Context<Self>) {
        let touched = std::mem::take(&mut self.chrome.chat_touched);
        let Some(chat) = self.project_sessions.chat.as_mut() else {
            return;
        };
        let mut newest_artifact = None;
        for file in &touched {
            let color = chat.agent_touched.get(file).copied();
            match chat.editor_area.tabs.iter().find(|tab| &tab.path == file) {
                Some(tab) => {
                    if let Some(editor) = tab.editor().cloned() {
                        editor.update(cx, |view, cx| {
                            view.set_agent_mark_color(color, cx);
                            view.handle_external_change(cx);
                        });
                    }
                }
                None if chat_core::folder::is_previewable(file) && file.is_file() => {
                    newest_artifact = Some(file.clone());
                }
                None => {}
            }
        }
        if let Some(path) = newest_artifact {
            self.queue_chat_preview(path, cx);
        }
    }

    /// Open in the right editor area as a preview (actually opened on the next render, which has a window).
    fn queue_chat_preview(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.chat_session().is_some() {
            self.queue_shell_effect(ShellEffect::Preview {
                target: SessionTarget::Chat,
                path,
                keeps_focus: true,
            });
        }
        cx.notify();
    }

    /// When the viewed chat changes, swap the right tabs: close artifacts from the previous chat
    /// (keep tabs with unsaved edits), and show the newest artifact of the new chat if there is one.
    fn sync_chat_artifact_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.chat_panel() else {
            return;
        };
        let (active_id, artifacts) = {
            let panel = panel.read(cx);
            (panel.active_chat_id(), panel.active_chat_artifacts())
        };
        if self.chrome.chat_shown == active_id {
            return;
        }
        self.chrome.chat_shown = active_id;
        self.save_state(cx);
        if self.chat_session().is_some() {
            self.queue_shell_effect(ShellEffect::CloseCleanTabs {
                target: SessionTarget::Chat,
            });
            match artifacts
                .into_iter()
                .find(|path| chat_core::folder::is_previewable(path))
            {
                Some(path) => self.queue_shell_effect(ShellEffect::Preview {
                    target: SessionTarget::Chat,
                    path,
                    keeps_focus: true,
                }),
                // The old field was assigned `None`: cancel a queued preview for Chat.
                None => self.pending_shell_effects.retain(|effect| {
                    !matches!(
                        effect,
                        ShellEffect::Preview {
                            target: SessionTarget::Chat,
                            ..
                        }
                    )
                }),
            }
        }
    }

    // ------------------------------------------------------------------
    // Row menu and deletion
    // ------------------------------------------------------------------

    fn open_chat_menu(
        &mut self,
        id: String,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.chrome.chat_menu = Some(ChatMenuState { id, position });
        cx.notify();
    }

    fn close_chat_menu(&mut self, cx: &mut Context<Self>) {
        if self.chrome.chat_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Delete. Ask first if files remain in the folder (default is "keep files").
    fn request_delete_chat(&mut self, id: String, cx: &mut Context<Self>) {
        let has_files = self
            .chat_panel()
            .is_some_and(|panel| panel.read(cx).chat_has_files(&id));
        if has_files {
            self.chrome.chat_delete_confirm = Some(id);
        } else if let Some(panel) = self.chat_panel() {
            panel.update(cx, |panel, cx| panel.delete_chat(&id, false, cx));
        }
        cx.notify();
    }

    fn confirm_delete_chat(&mut self, trash_files: bool, cx: &mut Context<Self>) {
        let Some(id) = self.chrome.chat_delete_confirm.take() else {
            return;
        };
        if let Some(panel) = self.chat_panel() {
            panel.update(cx, |panel, cx| panel.delete_chat(&id, trash_files, cx));
        }
        cx.notify();
    }

    /// Export the conversation as Markdown and place it directly under the chat folder (not in `artifacts/`, so it is
    /// not counted as an artifact). Open it in a tab if successful.
    fn export_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(panel) = self.chat_panel() else {
            return;
        };
        let neutral = self.theme.fg2;
        match panel.update(cx, |panel, cx| panel.export_chat_markdown(id, cx)) {
            Ok(path) => {
                self.push_toast(
                    i18n::t!("chat.exported", "path" => &path.display().to_string()).into(),
                    neutral,
                    cx,
                );
                if self.chat_session().is_some() {
                    self.queue_shell_effect(ShellEffect::Preview {
                        target: SessionTarget::Chat,
                        path,
                        keeps_focus: false,
                    });
                }
            }
            Err(message) => self.push_toast(message.into(), self.theme.err, cx),
        }
        cx.notify();
    }

    /// Destinations you can bring an artifact from Chat to: the project you return to when leaving Chat.
    pub(crate) fn chat_copy_target(&self) -> Option<(SharedString, PathBuf)> {
        if !self.chat_mode() {
            return None;
        }
        let slot = self
            .project_sessions
            .projects
            .get(self.project_sessions.active)?;
        Some((slot.name.clone(), slot.worktree.root().to_path_buf()))
    }

    /// Copy `source` to the project root. **Do not overwrite** (use ` 2`, ` 3`, … if the name exists).
    pub(crate) fn copy_to_project(
        &mut self,
        source: &Path,
        project_root: &Path,
        cx: &mut Context<Self>,
    ) {
        let neutral = self.theme.fg2;
        match copy_without_overwrite(source, project_root) {
            Ok(copied) => self.push_toast(
                i18n::t!("chat.copied_to_project", "path" => &copied.display().to_string()).into(),
                neutral,
                cx,
            ),
            Err(error) => {
                eprintln!("cannot copy to project: {error:#}");
                self.push_toast(
                    i18n::t!("chat.copy_failed", "message" => &error.to_string()).into(),
                    self.theme.err,
                    cx,
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    /// Chat mode body (between titlebar and statusbar).
    pub(crate) fn render_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let artifact_open = !self.active_session().editor_area.tabs.is_empty();
        // Show the right-hand thread before artifacts (closing it reveals the artifact tabs again).
        let peek = self
            .chrome
            .chat_peek
            .clone()
            .and_then(|panel| Some((self.chat_peek_session(&panel)?, panel)));
        let right_open = artifact_open || peek.is_some();
        let mut row = div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.render_rail(cx))
            .when(self.chrome.show_left, |row| {
                row.child(self.render_chat_sidebar(cx))
            })
            .child(self.render_chat_center(right_open, cx));
        if let Some((session_index, panel)) = peek {
            row = row.child(self.render_chat_peek(session_index, panel, cx));
        } else if artifact_open {
            row = row.child(self.render_chat_artifacts(cx));
        }
        row
    }

    /// Right = Editor thread. One row on top (project ⎇ branch, Open in Editor, ✕), below it that project's
    /// Agent panel itself (thread tabs, approval cards, composer all work as in Editor).
    fn render_chat_peek(
        &self,
        session_index: usize,
        panel: Entity<AgentPanel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let (name, color, branch) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| {
                (
                    slot.name.clone(),
                    slot.color,
                    slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
                )
            })
            .unwrap_or_else(|| (SharedString::default(), theme.fg2, None));
        let handoff = panel.clone();
        let button = |id: &'static str, label: SharedString| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
        };
        let header = div()
            .flex_none()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(7.))
            .pl(px(12.))
            .pr(px(6.))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.bg0)
            .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
            .child(
                div()
                    .flex_none()
                    .max_w(px(200.))
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(name),
            )
            .when_some(branch, |header, branch| {
                header.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("⎇ {branch}"))),
                )
            })
            .child(div().flex_1())
            .child(
                button(
                    "chat-peek-editor",
                    SharedString::from(i18n::t!("chat.peek_open_in_editor")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.hand_chat_peek_to_editor(handoff.clone(), window, cx);
                    }),
                ),
            )
            .child(
                button("chat-peek-close", SharedString::from("✕"))
                    .tooltip(Tooltip::text(
                        format!(
                            "{}  {}",
                            i18n::t!("chat.peek_close"),
                            keymap_core::keystroke_label("ctrl-w")
                        ),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_chat_peek(window, cx);
                        }),
                    ),
            );
        div()
            .flex_none()
            .w(gpui::relative(0.42))
            .min_w(px(420.))
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .border_l_1()
            .border_color(theme.border)
            // ⌘W target is here (it comes off when you click the conversation or an artifact).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| this.chrome.chat_peek_active = true),
            )
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(panel.cached(StyleRefinement::default().flex().flex_col().size_full())),
            )
    }

    /// "Editor threads" below the list: threads from all projects, ordered by those needing attention (approval /
    /// waiting for a question) → running → finished → idle. Click opens on the right. Hidden if there are no threads.
    fn render_chat_editor_threads(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme.clone();
        let mut rows: Vec<(
            SharedString,
            Entity<AgentPanel>,
            usize,
            agent_panel::AgentStatus,
        )> = Vec::new();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            let Some(session) = self.project_sessions.session(index) else {
                continue;
            };
            // Archived tasks are not shown (same as the thread list).
            if !slot.task_space.is_integration() && slot.task_space.phase == TaskPhase::Archived {
                continue;
            }
            for (panel, thread, status) in session.agent_statuses(cx) {
                rows.push((slot.name.clone(), panel, thread, status));
            }
        }
        if rows.is_empty() {
            return None;
        }
        rows.sort_by(|left, right| {
            right
                .3
                .activity
                .urgency()
                .cmp(&left.3.activity.urgency())
                .then_with(|| {
                    let at = |status: &agent_panel::AgentStatus| {
                        status.last_input_at_ms.unwrap_or(status.created_at_ms)
                    };
                    at(&right.3).cmp(&at(&left.3))
                })
        });
        let collapsed = self.chrome.chat_editor_threads_collapsed;
        let total = rows.len();
        let peeking = self.chrome.chat_peek.clone();
        let head = div()
            .id("chat-editor-threads-head")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(12.))
            .pt(px(8.))
            .pb(px(4.))
            .text_size(px(10.))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(theme.fg2)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg1))
            .child(if collapsed { "▸" } else { "▾" })
            .child(SharedString::from(i18n::t!("chat.editor_threads")))
            .child(
                div()
                    .font_weight(gpui::FontWeight::NORMAL)
                    .child(SharedString::from(total.to_string())),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.chrome.chat_editor_threads_collapsed =
                        !this.chrome.chat_editor_threads_collapsed;
                    cx.notify();
                }),
            );
        let mut section = div()
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme.border)
            .child(head);
        if collapsed {
            return Some(section.into_any_element());
        }
        let mut list = div()
            .id("chat-editor-threads")
            .flex()
            .flex_col()
            .max_h(px(240.))
            .overflow_y_scroll()
            .pb(px(6.));
        for (row_index, (project, panel, thread, status)) in rows.into_iter().enumerate() {
            let selected =
                peeking.as_ref() == Some(&panel) && panel.read(cx).active_thread() == thread;
            let color = status.color;
            let target = panel.clone();
            list = list.child(
                div()
                    .id(("chat-editor-thread", row_index))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .pl(px(9.))
                    .pr(px(10.))
                    .py(px(5.))
                    .border_l_2()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .when(selected, |element| {
                        element.bg(theme.bg2).border_color(color)
                    })
                    .when(!selected, |element| {
                        element.hover(|style| style.bg(theme.bg1))
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(agent_panel::activity_dot(
                                ("chat-editor-dot", row_index),
                                8.0,
                                color,
                                status.activity,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(if selected { theme.fg0 } else { theme.fg1 })
                                    .child(status.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(project),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_chat_peek(target.clone(), thread, window, cx);
                        }),
                    ),
            );
        }
        section = section.child(list);
        Some(section.into_any_element())
    }

    fn render_chat_center(&self, artifact_open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let panel = self.active_session().agent_panel.clone();
        div()
            .flex_1()
            .min_w(px(380.))
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .bg(theme.bg1)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| {
                    this.select_surface(SurfaceSelection::Agent);
                    this.chrome.chat_peek_active = false;
                }),
            )
            .children(self.render_chat_artifact_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    // Narrow the column only while the right side is closed (when open it is already narrow enough).
                    .when(!artifact_open, |column| {
                        column.max_w(px(CHAT_COLUMN_MAX_WIDTH))
                    })
                    .child(panel.cached(StyleRefinement::default().flex().flex_col().size_full())),
            )
    }

    /// Artifact strip for this chat (above the conversation). The tool card's `▣ Preview` disappears on restart
    /// (only the conversation body is persisted), so a **way back to artifacts** is always here. Hidden if none.
    fn render_chat_artifact_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme.clone();
        let artifacts: Vec<PathBuf> = self.chat_panel()?.read(cx).chat_artifacts().to_vec();
        if artifacts.is_empty() {
            return None;
        }
        let accent = self.accent();
        let open_path = self.active_tab_path();
        let mut bar = div()
            .id("chat-artifacts")
            .flex_none()
            .w_full()
            .h(px(30.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(14.))
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.));
        for (index, path) in artifacts.into_iter().enumerate() {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let shown = open_path.as_ref() == Some(&path);
            let target = path.clone();
            bar = bar.child(
                div()
                    .id(("chat-artifact", index))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .text_color(if shown { theme.fg0 } else { theme.fg1 })
                    // Only what is open gets a thread-colored underline (color identifies; do not fill the surface).
                    .when(shown, |chip| chip.border_b_2().border_color(accent))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("▣")
                    .child(SharedString::from(name))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            if this.chat_session().is_some() {
                                this.queue_shell_effect(ShellEffect::Preview {
                                    target: SessionTarget::Chat,
                                    path: target.clone(),
                                    keeps_focus: false,
                                });
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
        Some(bar.into_any_element())
    }

    /// Right = the existing editor area (tab bar + breadcrumbs + editor / preview). No artifact-only pane.
    fn render_chat_artifacts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex_none()
            .w(gpui::relative(0.42))
            .min_w(px(420.))
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .border_l_1()
            .border_color(theme.border)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, _cx| {
                    this.select_surface(SurfaceSelection::Editor);
                    this.chrome.chat_peek_active = false;
                }),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h_0()
                    .child(self.render_main_pane(cx)),
            )
    }

    fn render_chat_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let rows: Vec<agent_panel::ChatRow> = self
            .chat_panel()
            .map(|panel| panel.read(cx).chat_rows().to_vec())
            .unwrap_or_default();
        let searching = !self
            .chrome
            .chat_search
            .read(cx)
            .plain_text()
            .trim()
            .is_empty();
        let running = rows.iter().filter(|row| row.activity.is_some()).count();

        let new_button = div()
            .id("chat-new")
            .flex_none()
            .mx(px(10.))
            .mt(px(10.))
            .mb(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(7.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.fg0)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg2))
            .child("\u{ff0b}")
            .child(SharedString::from(i18n::t!("chat.new_chat")))
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(keymap_core::keystroke_label("ctrl-n"))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.new_chat(&NewChat, window, cx);
                }),
            );

        let search = div()
            .flex_none()
            .mx(px(10.))
            .mb(px(4.))
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.5))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.chrome.chat_search.clone())
                    .when(!searching, |field| {
                        field.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .left(px(2.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("chat.search_placeholder"))),
                        )
                    }),
            );

        let mut list = div()
            .id("chat-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(8.));
        if rows.is_empty() && searching {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("chat.no_results"))),
            );
        }
        let today = Date::today();
        let offset = chat_core::date::local_offset_seconds();
        let mut last_group: Option<ChatGroup> = None;
        for (index, row) in rows.iter().enumerate() {
            let group = if row.pinned {
                ChatGroup::Pinned
            } else {
                ChatGroup::Recency(Date::from_unix_ms_local(row.sort_at_ms, offset).recency(today))
            };
            if last_group != Some(group) && !searching {
                list = list.child(
                    div()
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .text_size(px(10.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.fg2)
                        .child(SharedString::from(group.label())),
                );
                last_group = Some(group);
            }
            list = list.child(self.render_chat_row(index, row, cx));
        }

        div()
            .relative() // reference for the resize handle on the right edge (absolute positioning)
            .flex_none()
            .w(px(self.chrome.explorer_width.max(CHAT_SIDEBAR_MIN_WIDTH)))
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.bg0)
            .border_r_1()
            .border_color(theme.border)
            .child(self.left_dock_resize_handle(cx))
            .child(new_button)
            .child(search)
            .child(list)
            .children(self.render_chat_editor_threads(cx))
            .child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "chat.agents_running",
                        "n" => running,
                        "total" => rows.len()
                    ))),
            )
    }

    fn render_chat_row(
        &self,
        index: usize,
        row: &agent_panel::ChatRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let color = row.color;
        let id = row.id.clone();
        let menu_id = row.id.clone();
        // State is shown by shape and motion (color only identifies): responding = spinner / approval pending and
        // done = existing dot / **outline only = the agent is not running** (being in the list does not mean a process).
        let dot = match row.activity {
            Some(activity) => agent_panel::activity_dot(("chat-dot", index), 8.0, color, activity),
            None => div()
                .w(px(8.))
                .h(px(8.))
                .rounded_full()
                .border_1()
                .border_color(color)
                .into_any_element(),
        };
        div()
            .id(("chat-row", index))
            .flex()
            .items_start()
            .gap(px(8.))
            .pl(px(9.))
            .pr(px(10.))
            .py(px(6.))
            .border_l_2()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .when(row.active, |element| {
                element.bg(theme.bg2).border_color(color)
            })
            .when(!row.active, |element| {
                element.hover(|style| style.bg(theme.bg1))
            })
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(dot),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(if row.active { theme.fg0 } else { theme.fg1 })
                            .when(row.active, |name| {
                                name.font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .child(row.name.clone()),
                    )
                    .when_some(row.snippet.clone(), |column, snippet| {
                        column.child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(snippet),
                        )
                    }),
            )
            .when(row.artifacts > 0, |element| {
                element.child(
                    div()
                        .flex_none()
                        .pt(px(2.))
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("▣ {}", row.artifacts))),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_chat_row(&id, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.open_chat_menu(menu_id.clone(), event.position, cx);
                }),
            )
    }

    pub(crate) fn render_chat_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.chrome.chat_menu.as_ref()?;
        let panel = self.chat_panel()?;
        let id = menu.id.clone();
        let position = menu.position;
        let (pinned, dir) = {
            let panel = panel.read(cx);
            (
                panel
                    .chat_rows()
                    .iter()
                    .any(|row| row.id == id && row.pinned),
                panel.chat_dir(&id).filter(|dir| dir.is_dir()),
            )
        };
        let (bg2, bg3, border, fg0, fg1, err) = (
            self.theme.bg2,
            self.theme.bg3,
            self.theme.border,
            self.theme.fg0,
            self.theme.fg1,
            self.theme.err,
        );
        let item = move |element_id: &'static str, label: String| {
            div()
                .id(element_id)
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(fg1)
                .cursor_pointer()
                .hover(move |style| style.bg(bg3).text_color(fg0))
                .child(label)
        };
        let mut menu_box = div()
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(220.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))]);

        let pin_id = id.clone();
        menu_box = menu_box.child(
            item(
                "chat-ctx-pin",
                if pinned {
                    i18n::t!("chat.unpin")
                } else {
                    i18n::t!("chat.pin")
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    if let Some(panel) = this.chat_panel() {
                        panel.update(cx, |panel, cx| panel.toggle_chat_pinned(&pin_id, cx));
                    }
                    this.close_chat_menu(cx);
                }),
            ),
        );
        if let Some(dir) = dir {
            menu_box = menu_box.child(
                item("chat-ctx-reveal", i18n::t!("chat.reveal_folder")).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        if let Err(error) = project::reveal_in_finder_local(&dir) {
                            eprintln!("cannot show folder: {error:#}");
                        }
                        this.close_chat_menu(cx);
                    }),
                ),
            );
        }
        // Continue in a new session (O15): continue a long chat in a new conversation with a summary preamble.
        let continue_id = id.clone();
        menu_box = menu_box.child(
            item("chat-ctx-continue", i18n::t!("agent.thread_menu_continue")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    this.close_chat_menu(cx);
                    let continued = this.chat_panel().is_some_and(|panel| {
                        panel.update(cx, |panel, cx| {
                            panel.continue_thread_in_new_session(&continue_id, cx)
                        })
                    });
                    if !continued {
                        this.push_toast(
                            SharedString::from(i18n::t!("agent.handoff_unavailable")),
                            this.theme.fg2,
                            cx,
                        );
                    }
                }),
            ),
        );
        let export_id = id.clone();
        menu_box = menu_box.child(
            item("chat-ctx-export", i18n::t!("chat.export_markdown")).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    this.close_chat_menu(cx);
                    this.export_chat(&export_id, cx);
                }),
            ),
        );
        menu_box = menu_box.child(div().h(px(1.)).bg(border).my(px(3.)));
        let delete_id = id.clone();
        menu_box = menu_box.child(
            item("chat-ctx-delete", i18n::t!("chat.delete"))
                .text_color(err)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.close_chat_menu(cx);
                        this.request_delete_chat(delete_id.clone(), cx);
                    }),
                ),
        );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_chat_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.close_chat_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }

    /// "Move files to trash / keep files". Let the user choose what is lost (never a full delete).
    pub(crate) fn render_chat_delete_confirm(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let id = self.chrome.chat_delete_confirm.clone()?;
        let panel = self.chat_panel()?;
        let (name, dir) = {
            let panel = panel.read(cx);
            (
                panel
                    .chat_rows()
                    .iter()
                    .find(|row| row.id == id)
                    .map(|row| row.name.clone())
                    .unwrap_or_default(),
                panel.chat_dir(&id),
            )
        };
        let theme = self.theme.clone();
        let button = |element_id: &'static str, label: String, primary: bool| {
            div()
                .id(element_id)
                .px(px(12.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { theme.fg2 } else { theme.border })
                .when(primary, |element| element.bg(theme.bg3))
                .text_size(px(12.))
                .text_color(if primary { theme.fg0 } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
        };
        let dialog = div()
            .w(px(440.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(10.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(32.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(
                        i18n::t!("chat.delete_confirm_title", "name" => name.as_ref()),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("chat.delete_confirm_body"))),
            )
            .when_some(dir, |dialog, dir| {
                dialog.child(
                    div()
                        .text_size(px(11.))
                        .font_family(ui::code_font(cx))
                        .text_color(theme.fg2)
                        .child(SharedString::from(dir.display().to_string())),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .pt(px(4.))
                    .child(
                        button("chat-delete-cancel", i18n::t!("chat.cancel"), false).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.chrome.chat_delete_confirm = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        button(
                            "chat-delete-trash",
                            i18n::t!("chat.delete_trash_files"),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.confirm_delete_chat(true, cx)),
                        ),
                    )
                    .child(
                        button("chat-delete-keep", i18n::t!("chat.delete_keep_files"), true)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    this.confirm_delete_chat(false, cx)
                                }),
                            ),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(140.))
                .bg(gpui::hsla(0., 0., 0., 0.4))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.chrome.chat_delete_confirm = None;
                        cx.notify();
                    }),
                )
                .child(dialog)
                .into_any_element(),
        )
    }

    /// Titlebar pill. Chat belongs to no project, so it shows neither a branch nor a color.
    /// Borderless like the project chip (2026-11-30 redesign).
    pub(crate) fn render_chat_pill(&self) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(6.))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("titlebar.chat"))),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("chat.no_project"))),
            )
    }

    /// Statusbar left: folder of the chat currently viewed (click opens it in Finder).
    pub(crate) fn render_chat_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let dir = self
            .chat_panel()
            .and_then(|panel| panel.read(cx).active_chat_dir())
            .filter(|dir| dir.is_dir());
        let label = match &dir {
            Some(dir) => display_home_relative(dir),
            None => i18n::t!("chat.no_folder"),
        };
        div()
            .id("chat-status-folder")
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(10.5))
            .child(
                div()
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("titlebar.chat"))),
            )
            .child(
                div()
                    .font_family(ui::code_font(cx))
                    .text_color(theme.fg2)
                    .child(SharedString::from(label)),
            )
            .when_some(dir, |element, dir| {
                element.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, _window, _cx| {
                        if let Err(error) = project::reveal_in_finder_local(&dir) {
                            eprintln!("cannot show folder: {error:#}");
                        }
                    }),
                )
            })
    }
}

/// Copy `source` into `directory`. If the name exists, append ` 2`, ` 3`, …. Decide this by the outcome of
/// **`create_new`, not an existence check** (checking then writing would overwrite a file created in between).
fn copy_without_overwrite(source: &Path, directory: &Path) -> std::io::Result<PathBuf> {
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = source
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    let bytes = std::fs::read(source)?;
    for attempt in 1..=999 {
        let name = if attempt == 1 {
            format!("{stem}{extension}")
        } else {
            format!("{stem} {attempt}{extension}")
        };
        let target = directory.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(&bytes)?;
                return Ok(target);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many files with the same name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_never_overwrites_what_the_project_already_has() {
        let base = std::env::temp_dir().join(format!(
            "mycoder_chat_copy_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let artifact = base.join("timer.html");
        std::fs::write(&artifact, "new").unwrap();
        std::fs::write(project.join("timer.html"), "mine").unwrap();

        let copied = copy_without_overwrite(&artifact, &project).unwrap();
        assert_eq!(copied, project.join("timer 2.html"));
        assert_eq!(
            std::fs::read_to_string(project.join("timer.html")).unwrap(),
            "mine"
        );
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "new");
        let _ = std::fs::remove_dir_all(base);
    }
}

/// Shape `~/Documents/mycoder/…` (fold the home directory to `~`).
fn display_home_relative(path: &Path) -> String {
    if let Some(home) = paths::home_dir() {
        if let Ok(rest) = path.strip_prefix(&home) {
            return format!("~/{}", rest.display());
        }
    }
    path.display().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatGroup {
    Pinned,
    Recency(Recency),
}

impl ChatGroup {
    fn label(self) -> String {
        match self {
            ChatGroup::Pinned => i18n::t!("chat.group_pinned"),
            ChatGroup::Recency(Recency::Today) => i18n::t!("chat.group_today"),
            ChatGroup::Recency(Recency::Yesterday) => i18n::t!("chat.group_yesterday"),
            ChatGroup::Recency(Recency::ThisWeek) => i18n::t!("chat.group_week"),
            ChatGroup::Recency(Recency::Older) => i18n::t!("chat.group_older"),
        }
    }
}
