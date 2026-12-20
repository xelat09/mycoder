//! Small shared labels: breadcrumbs, activity and thread times, beacon dots.

use crate::workspace::*;

pub(crate) fn breadcrumb_text(root: Option<&Path>, path: Option<&Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let relative = match root.and_then(|root| path.strip_prefix(root).ok()) {
        Some(relative) => relative,
        None => {
            return path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
        }
    };
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" › ")
}

/// Whether a Task name is still a placeholder ("Task" / "Task <number>"). Determines AI naming handoff (2026-07-24).
pub(crate) fn is_placeholder_task_title(title: &str) -> bool {
    title == "Task"
        || title
            .strip_prefix("Task ")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Folder names for the last `max` levels of a path (excluding root `/`). For explorer breadcrumbs of parent levels.
/// Titlebar beacon dot. Repeated status animation is consolidated in the mascot; this is a static indicator.
pub(crate) fn beacon_dot(
    _id: impl Into<gpui::ElementId>,
    color: Hsla,
    running: bool,
) -> gpui::AnyElement {
    let base = if running { color } else { color.alpha(0.5) };
    div()
        .size(px(8.))
        .rounded(px(4.))
        .flex_none()
        .bg(base)
        .into_any_element()
}

/// Thread status → display label (shared by beacon / footer rollup / ⌘O / herd, i18n).
pub(crate) fn activity_label(activity: agent_panel::ThreadActivity) -> SharedString {
    use agent_panel::ThreadActivity;
    match activity {
        ThreadActivity::Working => i18n::t!("agent.state_working").into(),
        ThreadActivity::Blocked => i18n::t!("agent.state_blocked").into(),
        ThreadActivity::Done { interrupted: false } => i18n::t!("agent.state_done").into(),
        ThreadActivity::Done { interrupted: true } => {
            i18n::t!("agent.state_done_interrupted").into()
        }
        ThreadActivity::Idle => i18n::t!("agent.state_idle").into(),
    }
}

/// One line "Started N minutes ago · Last input N minutes ago" (shared by herd rows / Fleet cell status rows, M14).
/// Shows at a glance when it started and when input last happened. If there is no input yet, show only "Started …".
pub(crate) fn thread_times_label(
    created_at_ms: i64,
    last_input_at_ms: Option<i64>,
) -> SharedString {
    let started =
        i18n::t!("time.started", "when" => agent_panel::relative_time_label(created_at_ms));
    match last_input_at_ms {
        Some(last_input_at_ms) => SharedString::from(format!(
            "{started} · {}",
            i18n::t!("time.last_input", "when" => agent_panel::relative_time_label(last_input_at_ms))
        )),
        None => SharedString::from(started),
    }
}
