//! Workspace focus, window activation and the visual ticker.

use crate::workspace::*;

impl Focusable for Workspace {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.active_editor() {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl Workspace {
    /// Clock bundling the Control mascot's 10 fps and the low-frequency awaiting-approval pulse (2 fps when alone).
    /// Stops itself on the next tick when its target is not visible or the window becomes inactive.
    pub(super) fn ensure_visual_ticker(&mut self, cx: &mut Context<Self>) {
        if self.visual_ticker {
            return;
        }
        self.visual_ticker = true;
        cx.spawn(async move |workspace, cx| loop {
            let next_delay = workspace.update(cx, |workspace, cx| {
                let attention_visible = workspace.active_session_mut().waiting_thread.is_some();
                if !workspace.window_active || !attention_visible {
                    workspace.visual_ticker = false;
                    return None;
                }
                workspace.visual_tick = workspace.visual_tick.wrapping_add(1);
                cx.notify();
                Some(std::time::Duration::from_secs(1))
            });
            let Ok(Some(delay)) = next_delay else {
                break;
            };
            cx.background_executor().timer(delay).await;
        })
        .detach();
    }

    /// Mirrors whether the window is active (the OS key window). Called from both window-activation notifications and render.
    /// GPUI calls the notification before redrawing, so handle the moment it came forward exactly once here
    /// (detecting the transition only in render would miss it because the notification already set the value).
    pub(super) fn set_window_active(&mut self, active: bool) {
        let was_active = self.window_active;
        self.window_active = active;
        if active && !was_active {
            // The window came forward = a worktree may have been created/deleted externally (O21, instead of polling).
            self.forget_fleet_worktrees();
        }
    }
}
