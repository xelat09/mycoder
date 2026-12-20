//! OS desktop notifications (O12).
//!
//! The bottom-right toast is only visible while mycoder is in view. Turn completion / failure, awaiting approval,
//! and awaiting a question are also posted to the notification center **only when that window is not being viewed** (another window or app, or hidden).
//! When it is in view, the toast is enough, so nothing is posted. Respects thread mute and the `system_notifications` setting.
//!
//! - Notifications for the same thread replace each other by tag (the thread's persistent id), so they do not pile up.
//! - Clicking brings the app forward and jumps to that thread (same `jump_to_thread` as a toast click).
//!   The destination is looked up in the tag → [`NotificationTarget`] table (notifications only carry strings).
//! - The actual posting is done by GPUI notifications. **With `cargo run`, which has no bundle ID,
//!   GPUI does nothing** (notifications appear only when launched from an installed app).

use crate::workspace::*;
use agent_panel::TurnOutcome;
use gpui::{SystemNotification, WeakEntity, WindowHandle};

/// What to notify about (changes the wording of the title).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAlert {
    Done,
    Interrupted,
    Failed,
    Permission,
    Question,
}

impl AgentAlert {
    pub(crate) fn from_outcome(outcome: TurnOutcome) -> Self {
        match outcome {
            TurnOutcome::Completed => AgentAlert::Done,
            TurnOutcome::Interrupted => AgentAlert::Interrupted,
            TurnOutcome::Failed => AgentAlert::Failed,
        }
    }

    fn title(self, thread: &str) -> String {
        match self {
            AgentAlert::Done => i18n::t!("notify.done", "thread" => thread),
            AgentAlert::Interrupted => i18n::t!("notify.interrupted", "thread" => thread),
            AgentAlert::Failed => i18n::t!("notify.failed", "thread" => thread),
            AgentAlert::Permission => i18n::t!("notify.permission", "thread" => thread),
            AgentAlert::Question => i18n::t!("notify.question", "thread" => thread),
        }
    }
}

/// Whether that window is being viewed = the app's frontmost window is this one **and** the OS has this window as the key window.
/// Checking only the frontmost window misses inactive cases, so also check the key window
/// = notifications still appear while "keep running while hidden" is active (R15).
pub(crate) fn looking_at_window(front_window: bool, key_window: bool) -> bool {
    front_window && key_window
}

/// Whether to post an OS notification: enabled in settings, thread not muted, and **that window is not being viewed**
/// (window inactive, or the app is hidden / not frontmost).
pub(crate) fn should_post_system_notification(
    enabled: bool,
    muted: bool,
    looking_at_window: bool,
) -> bool {
    enabled && !muted && !looking_at_window
}

/// The notification tag (the key used to replace notifications for the same thread).
pub(crate) fn notification_tag(thread_id: &str) -> SharedString {
    SharedString::from(format!("mycoder-thread-{thread_id}"))
}

/// The body = where (project / Task / Chat) + what. If either is empty, use only the other.
fn notification_body(place: &str, detail: &str) -> String {
    match (place.trim().is_empty(), detail.trim().is_empty()) {
        (false, false) => format!("{place} — {detail}"),
        (false, true) => place.to_string(),
        (true, _) => detail.to_string(),
    }
}

/// The destination of a clicked notification (persistent ids of window, panel, and thread).
#[derive(Clone)]
struct NotificationTarget {
    window: WindowHandle<Workspace>,
    panel: WeakEntity<AgentPanel>,
    thread_id: String,
}

/// tag → destination. One row per thread (replaced), so it never exceeds the number of threads.
#[derive(Default)]
struct SystemNotificationTargets(HashMap<SharedString, NotificationTarget>);

impl gpui::Global for SystemNotificationTargets {}

/// Wire up app-wide notification handling once at startup (called from main): the destination when a notification is clicked, and
/// recounting the Dock badge (whenever the thread state ledger changes).
pub fn install_agent_notifications(cx: &mut App) {
    cx.on_system_notification_response(|response, cx| open_notified_thread(&response.tag, cx));
    cx.observe_global::<agent_panel::RunningRegistry>(super::dock_badge::refresh_dock_badge)
        .detach();
}

/// A notification was clicked: bring the app forward and jump to that thread in that window. If the window or thread no longer exists,
/// just bring the app forward. `activate_window` restores a minimized window.
fn open_notified_thread(tag: &SharedString, cx: &mut App) {
    cx.activate(true);
    let target = cx
        .try_global::<SystemNotificationTargets>()
        .and_then(|targets| targets.0.get(tag).cloned());
    let Some(target) = target else {
        return;
    };
    let opened = target.window.update(cx, |workspace, window, cx| {
        window.activate_window();
        workspace.jump_to_notified_thread(&target.panel, &target.thread_id, window, cx);
    });
    if let Err(error) = opened {
        eprintln!("no window for the notification destination: {error:#}");
    }
}

impl Workspace {
    /// Whether this window is currently being viewed (app frontmost and this window is key). False when hidden, in another app, or
    /// viewing another window ([`looking_at_window`]).
    pub(crate) fn is_looking_at_this_window(&self, cx: &App) -> bool {
        let front_window = self
            .window_handle
            .is_some_and(|handle| cx.active_window() == Some(handle));
        looking_at_window(front_window, self.window_active)
    }

    /// Post an agent event to the OS notification center (whether to post is decided by
    /// [`should_post_system_notification`]). `place` = where (project name / Task name / Chat).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn post_agent_notification(
        &mut self,
        alert: AgentAlert,
        panel: &Entity<AgentPanel>,
        thread_id: &SharedString,
        thread: &SharedString,
        place: &str,
        detail: &str,
        muted: bool,
        cx: &mut Context<Self>,
    ) {
        // Keep it in the notification history (bell, O13) regardless of visibility (but do not keep muted ones).
        if !muted {
            self.record_inbox(
                alert.title(thread),
                notification_body(place, detail),
                panel,
                thread_id,
                cx,
            );
        }
        let enabled = settings::get(cx).system_notifications;
        if !should_post_system_notification(enabled, muted, self.is_looking_at_this_window(cx)) {
            return;
        }
        let Some(window) = self
            .window_handle
            .and_then(|handle| handle.downcast::<Workspace>())
        else {
            return;
        };
        let tag = notification_tag(thread_id);
        cx.default_global::<SystemNotificationTargets>().0.insert(
            tag.clone(),
            NotificationTarget {
                window,
                panel: panel.downgrade(),
                thread_id: thread_id.to_string(),
            },
        );
        cx.show_system_notification(SystemNotification {
            tag,
            title: SharedString::from(alert.title(thread)),
            body: SharedString::from(notification_body(place, detail)),
            actions: Vec::new(),
        });
    }

    /// Destination of a clicked notification: for a Chat thread, open Chat and go to that chat; for a project thread,
    /// go to that project + thread just like a toast click (or the Task card during Fleet).
    pub(crate) fn jump_to_notified_thread(
        &mut self,
        panel: &WeakEntity<AgentPanel>,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = panel.upgrade() else {
            return;
        };
        let Some(thread_index) = panel.read(cx).thread_position(thread_id) else {
            return; // the thread was closed
        };
        if self.chat_panel().as_ref() == Some(&panel) {
            self.set_chat_mode(true, window, cx);
            panel.update(cx, |panel, cx| panel.open_chat(thread_id, cx));
            return;
        }
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.fleet_agents.contains(&panel))
        else {
            return;
        };
        // Agents added in Fleet may not be the session's current operation target.
        self.project_sessions.projects[session_index]
            .session
            .agent_panel = panel;
        self.jump_to_thread(session_index, thread_index, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifies_only_when_nobody_is_looking() {
        assert!(should_post_system_notification(true, false, false));
        assert!(
            !should_post_system_notification(true, false, true),
            "a toast is enough while that window is being viewed"
        );
    }

    /// Even if a frontmost-window record remains, if it is not the key window (hidden or another app), treat it as not viewed.
    #[test]
    fn a_hidden_or_background_window_is_not_being_looked_at() {
        assert!(looking_at_window(true, true));
        assert!(
            !looking_at_window(true, false),
            "when mainWindow remains while hidden"
        );
        assert!(
            !looking_at_window(false, true),
            "another window is frontmost"
        );
        assert!(!looking_at_window(false, false));
    }

    #[test]
    fn a_muted_thread_or_the_setting_turns_it_off() {
        assert!(!should_post_system_notification(true, true, false), "muted");
        assert!(
            !should_post_system_notification(false, false, false),
            "disabled in settings"
        );
    }

    /// R15: after "hide and keep running" (window is not key), an awaiting-approval event posts an OS notification, and
    /// clicking it returns to that thread in that window (even if a different thread was frontmost). While viewing,
    /// nothing is posted (a toast is enough). The processing at the moment we return to the front via a notification (the O21 worktree re-read) is also
    /// not missed (even if the key window is updated before render).
    #[gpui::test]
    fn a_hidden_window_still_notifies_and_the_notification_leads_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_system_notifications_{}",
            std::process::id()
        ));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("can remove leftovers from the previous run");
        }
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("can create the temp folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("can write");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            // The test OS also posts no notification without an identity (equivalent to a mac bundle ID), just like the production `.app`.
            cx.set_app_identity("dev.mycoder.test", "mycoder");
            install_agent_notifications(cx);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        let panel = workspace.read_with(cx, |workspace, _| {
            workspace.project_sessions.projects[0]
                .session
                .agent_panel
                .clone()
        });
        // Use two threads and leave the first one frontmost (the notification comes from the second).
        panel.update(cx, |panel, cx| {
            panel.new_thread(cx);
            panel.focus_thread(0, cx);
        });
        let thread_id = panel
            .read_with(cx, |panel, _| panel.thread_id(1))
            .expect("second thread");
        let permission_waiting = |cx: &mut gpui::VisualTestContext| {
            panel.update(cx, |_, cx| {
                cx.emit(agent_panel::PanelEvent::PermissionWaiting {
                    thread: "thread-2".into(),
                    thread_id: thread_id.clone(),
                    thread_index: 1,
                    color: gpui::hsla(0., 0., 0.5, 1.),
                    title: "Writing to main.rs".into(),
                    muted: false,
                })
            });
            cx.run_until_parked();
        };

        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, cx| workspace.is_looking_at_this_window(cx)));
        permission_waiting(cx);
        assert!(
            cx.shown_system_notifications().is_empty(),
            "a toast is enough while viewing"
        );

        // Hide it (the app is no longer frontmost and the window is no longer key).
        cx.deactivate_window();
        assert!(!workspace.read_with(cx, |workspace, cx| workspace.is_looking_at_this_window(cx)));
        permission_waiting(cx);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1, "notifications appear while hidden");
        assert_eq!(shown[0].tag, notification_tag(&thread_id));

        // The worktree list read while hidden (O21). Returning to the front re-reads it = the cached value becomes stale.
        workspace.update(cx, |workspace, _| {
            workspace
                .chrome
                .fleet_worktrees
                .insert("test-repository".into(), Some(Vec::new()));
        });
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
            tag: shown[0].tag.clone(),
            action_id: None,
        });
        cx.run_until_parked();
        assert_eq!(
            panel.read_with(cx, |panel, _| panel.active_thread()),
            1,
            "clicking returns to the thread that notified"
        );
        assert!(workspace.read_with(cx, |workspace, cx| workspace.is_looking_at_this_window(cx)));
        assert!(
            workspace.read_with(cx, |workspace, _| !workspace
                .chrome
                .fleet_worktrees
                .contains_key("test-repository")),
            "mark the worktree list as stale the moment we return to the front (O21)"
        );
        if let Err(error) = std::fs::remove_dir_all(&root) {
            eprintln!("cannot remove the temp folder: {error}");
        }
    }

    #[test]
    fn one_thread_keeps_one_notification() {
        assert_eq!(notification_tag("t1"), notification_tag("t1"));
        assert_ne!(notification_tag("t1"), notification_tag("t2"));
    }

    #[test]
    fn the_body_names_the_place_then_the_detail() {
        assert_eq!(
            notification_body("mycoder", "all green"),
            "mycoder — all green"
        );
        assert_eq!(notification_body("mycoder", ""), "mycoder");
        assert_eq!(notification_body("", "all green"), "all green");
    }
}
