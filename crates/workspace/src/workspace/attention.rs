//! Waiting for confirmation (UI-SPEC §8): How to count the number of cases and tally the red circles, white dots, and statusbar.
//!
//! Badges, totals, and Dock are derived using the same counting method from the thread state (`AgentPanel::attention_counts`).
//! Both Editor and Fleet produce the same thing.

use crate::workspace::*;
use agent_panel::AttentionCounts;

/// Color of red circle numbers. White is difficult to read on `err` (3.2:1), so fix it to dark colors for all themes.
const BADGE_TEXT: u32 = 0x16181e;

impl Workspace {
    /// Number of items per frame (workspace) on the rail. Failed Task and unjudged breakdown proposal are thread
    /// I'm counting on you, regardless of your condition. Archived Task is not counted (it does not appear in the list).
    pub(crate) fn slot_attention(&self, index: usize, cx: &App) -> AttentionCounts {
        let (Some(slot), Some(session)) = (
            self.project_sessions.projects.get(index),
            self.project_sessions.session(index),
        ) else {
            return AttentionCounts::default();
        };
        let is_task = !slot.task_space.is_integration();
        if is_task && slot.task_space.phase == TaskPhase::Archived {
            return AttentionCounts::default();
        }
        let mut counts = AttentionCounts::default();
        for panel in &session.fleet_agents {
            counts += panel.read(cx).attention_counts();
        }
        if is_task && slot.task_space.phase == TaskPhase::Failed {
            counts.waiting += 1;
            counts.unread = 0; // Do not double count the same event as unconfirmed
        }
        if self.integration_slot_for(slot.repository_key()) == Some(index) {
            counts.waiting += self.captain_proposals_for(slot.repository_key()).count();
        }
        counts
    }

    /// Total number of items in the same repository (Task's worktree is not listed on the rail, so it is added to the parent frame).
    pub(crate) fn repository_attention(&self, repository: &str, cx: &App) -> AttentionCounts {
        let mut counts = AttentionCounts::default();
        for (index, slot) in self.project_sessions.projects.iter().enumerate() {
            if slot.repository_key() == repository {
                counts += self.slot_attention(index, cx);
            }
        }
        counts
    }

    /// Total count for this window (all workspaces + Chat).
    pub(crate) fn attention_totals(&self, cx: &App) -> AttentionCounts {
        let mut counts = AttentionCounts::default();
        for index in 0..self.project_sessions.projects.len() {
            counts += self.slot_attention(index, cx);
        }
        if let Some(panel) = self.chat_panel() {
            counts += panel.read(cx).attention_counts();
        }
        counts
    }

    /// Red circle (number of items waiting for you). Height 16px·10px Bold.
    pub(crate) fn attention_badge(&self, count: usize) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(16.))
            .h(px(16.))
            .px(px(4.))
            .rounded(px(8.))
            .bg(self.theme.err)
            .text_size(px(10.))
            .line_height(px(16.))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::rgb(BADGE_TEXT))
            .child(SharedString::from(badge_label(count)))
    }

    /// Badge on the box icon: a red circle when something is waiting for you; otherwise a white circle with the count when there are unseen items.
    pub(crate) fn attention_count_mark(&self, counts: AttentionCounts) -> Option<gpui::AnyElement> {
        if counts.waiting > 0 {
            return self.attention_mark(counts);
        }
        (counts.unread > 0).then(|| {
            div()
                .absolute()
                .top(px(-7.))
                .right(px(-8.))
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(20.))
                .h(px(20.))
                .px(px(4.))
                .rounded(px(10.))
                .bg(self.theme.fg0)
                .border_2()
                .border_color(self.theme.bg0)
                .text_size(px(10.))
                .line_height(px(16.))
                .font_weight(FontWeight::BOLD)
                .text_color(self.theme.bg0)
                .child(SharedString::from(badge_label(counts.unread)))
                .into_any_element()
        })
    }

    /// Badge at the top right of the icon: a red circle when something is waiting for you, a white dot when there are only unseen items, nothing when neither,
    /// Cut out in the same color as the surface with a 2px outline to lift it off the icon. The parent uses `.relative()`.
    pub(crate) fn attention_mark(&self, counts: AttentionCounts) -> Option<gpui::AnyElement> {
        let surface = self.theme.bg0;
        if counts.waiting > 0 {
            return Some(
                self.attention_badge(counts.waiting)
                    .absolute()
                    .top(px(-7.))
                    .right(px(-8.))
                    .min_w(px(20.))
                    .h(px(20.))
                    .rounded(px(10.))
                    .border_2()
                    .border_color(surface)
                    .into_any_element(),
            );
        }
        (counts.unread > 0).then(|| {
            div()
                .absolute()
                .top(px(-3.))
                .right(px(-3.))
                .size(px(12.))
                .rounded_full()
                .bg(self.theme.fg0)
                .border_2()
                .border_color(surface)
                .into_any_element()
        })
    }

    /// Center rollup in the status bar: `[2] waiting for you · 2 unseen · 1 running`. Omit zero items; if all are zero,
    /// show nothing. Clicking jumps to the next approval request (same as ⌘⇧U).
    pub(crate) fn render_attention_summary(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let counts = self.attention_totals(cx);
        let container = div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .h_full();
        if counts == AttentionCounts::default() {
            return container.into_any_element();
        }
        let separator = || {
            div()
                .text_color(theme.fg2)
                .px(px(2.))
                .child(SharedString::from("·"))
        };
        let mut summary = div()
            .id("statusbar-attention")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(20.))
            .px(px(8.))
            .rounded(px(4.))
            .text_size(px(10.5))
            .text_color(theme.fg1)
            .whitespace_nowrap();
        let mut first = true;
        if counts.waiting > 0 {
            summary = summary.child(self.attention_badge(counts.waiting)).child(
                div()
                    .text_color(theme.fg0)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(SharedString::from(i18n::t!("attention.waiting"))),
            );
            first = false;
        }
        if counts.unread > 0 {
            if !first {
                summary = summary.child(separator());
            }
            summary = summary.child(SharedString::from(
                i18n::t!("attention.unread", "n" => counts.unread),
            ));
            first = false;
        }
        if counts.working > 0 {
            if !first {
                summary = summary.child(separator());
            }
            summary = summary.child(SharedString::from(
                i18n::t!("attention.working", "n" => counts.working),
            ));
        }
        let clickable = counts.to_check() > 0;
        container
            .child(summary.when(clickable, |summary| {
                summary
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2))
                    .tooltip(Tooltip::text(i18n::t!("attention.next_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.control_next(&ControlNext, window, cx);
                        }),
                    )
            }))
            .into_any_element()
    }
}

/// Compact the count when it exceeds two digits (keep the circle width).
pub(crate) fn badge_label(count: usize) -> String {
    if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_workspace<'a>(
        cx: &'a mut gpui::TestAppContext,
        name: &str,
    ) -> (
        Entity<Workspace>,
        &'a mut gpui::VisualTestContext,
        std::path::PathBuf,
    ) {
        let root = std::env::temp_dir().join(format!("mycoder_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Create a working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"system_notifications":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
        });
        let (workspace, vcx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        (workspace, vcx, root)
    }

    /// Count the same way in Editor and Fleet. Do not double-count failed Tasks as unseen.
    #[gpui::test]
    fn counts_are_the_same_in_editor_and_fleet(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = open_workspace(cx, "attention_counts");
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(workspace.attention_totals(cx), AttentionCounts::default());
            let panel = workspace.active_session_mut().agent_panel.clone();
            panel.update(cx, |panel, cx| panel.debug_ask_question(cx));
            let editor = workspace.attention_totals(cx);
            assert_eq!(editor.waiting, 1);
            assert_eq!(
                workspace.attention_badge_count(cx),
                1,
                "same count in the dock"
            );
            let repository = workspace.project_sessions.projects[0]
                .repository_key()
                .to_string();
            assert_eq!(workspace.repository_attention(&repository, cx), editor);

            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            assert_eq!(workspace.attention_totals(cx), editor, "same in Fleet");
        });
        std::fs::remove_dir_all(&root).ok();
    }

    /// ⌘⇧U also works in Editor and advances to the next item after the one currently viewed.
    #[gpui::test]
    fn next_goes_to_the_thread_waiting_from_the_editor(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = open_workspace(cx, "attention_next");
        let panel = workspace.read_with(cx, |workspace, _| {
            workspace.active_session().agent_panel.clone()
        });
        panel.update(cx, |panel, cx| {
            panel.new_thread(cx);
            panel.new_thread(cx);
            panel.focus_thread(1, cx);
            panel.debug_ask_question(cx);
            panel.focus_thread(0, cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(!workspace.chrome.fleet_mode);
            workspace.control_next(&ControlNext, window, cx);
        });
        assert_eq!(
            panel.read_with(cx, |panel, _| panel.active_thread()),
            1,
            "jump to the thread waiting for you"
        );
        // However many times it is pressed, stay on the only pending request (it remains until answered).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.control_next(&ControlNext, window, cx);
        });
        assert_eq!(panel.read_with(cx, |panel, _| panel.active_thread()), 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn badge_label_caps_at_two_digits() {
        assert_eq!(badge_label(1), "1");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
    }

    #[test]
    fn counts_split_each_activity_and_only_check_what_needs_a_person() {
        use agent_panel::ThreadActivity;
        let mut counts = AttentionCounts::default();
        for activity in [
            ThreadActivity::Blocked,
            ThreadActivity::Blocked,
            ThreadActivity::Done { interrupted: false },
            ThreadActivity::Done { interrupted: true },
            ThreadActivity::Done { interrupted: false },
            ThreadActivity::Working,
            ThreadActivity::Idle,
        ] {
            counts.add_activity(activity);
        }
        assert_eq!(
            counts,
            AttentionCounts {
                waiting: 2,
                unread: 3,
                working: 1
            }
        );
        assert_eq!(
            counts.to_check(),
            5,
            "running and approved items do not count as awaiting approval"
        );
    }
}
