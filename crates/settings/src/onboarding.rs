//! Onboarding steps and the first-launch card (UI-SPEC §12).

use super::*;
use gpui::{Div, FontWeight, MouseButton};

/// Onboarding steps (UI-SPEC §12 "Onboarding"). View memory only (not written to settings.json).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OnboardingStep {
    /// ① Choose the AI agent to use (install it and log in).
    #[default]
    Agents,
    /// ② The terminal `mycodercli` command.
    Command,
    /// ③ The folder to work in.
    Folder,
}

impl OnboardingStep {
    const ALL: [OnboardingStep; 3] = [Self::Agents, Self::Command, Self::Folder];

    fn label(self) -> String {
        match self {
            Self::Agents => i18n::t!("settings.onboarding_step_agents"),
            Self::Command => i18n::t!("settings.onboarding_step_command"),
            Self::Folder => i18n::t!("settings.onboarding_step_folder"),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Agents => Some(Self::Command),
            Self::Command => Some(Self::Folder),
            Self::Folder => None,
        }
    }

    fn previous(self) -> Option<Self> {
        match self {
            Self::Agents => None,
            Self::Command => Some(Self::Agents),
            Self::Folder => Some(Self::Command),
        }
    }
}

impl SettingsView {
    /// One onboarding card (UI-SPEC §12 "Onboarding"): header (welcome + step row) → contents of the
    /// current step → bottom buttons (Back / Next, Get Started).
    pub(crate) fn onboarding_body(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let step = self.onboarding_step;
        let note = |text: String| {
            div()
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
        };
        // Step row: done = ✓ (bg3), current = number (fg1 border) + bold, upcoming = number
        // (border). Not clickable.
        let mut steps = div().flex().flex_wrap().items_center().gap(px(16.));
        let current = OnboardingStep::ALL
            .iter()
            .position(|candidate| *candidate == step)
            .unwrap_or(0);
        for (position, candidate) in OnboardingStep::ALL.iter().enumerate() {
            let done = position < current;
            let active = position == current;
            let mark = div()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(px(10.5))
                .when(done, |mark| {
                    mark.bg(theme.bg3).text_color(theme.fg2).child("✓")
                })
                .when(!done, |mark| {
                    mark.border_1()
                        .border_color(if active { theme.fg1 } else { theme.border })
                        .text_color(if active { theme.fg0 } else { theme.fg2 })
                        .child(SharedString::from((position + 1).to_string()))
                });
            steps = steps.child(
                div().flex().items_center().gap(px(6.)).child(mark).child(
                    div()
                        .text_size(px(11.5))
                        .text_color(if active { theme.fg0 } else { theme.fg2 })
                        .when(active, |label| label.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(candidate.label())),
                ),
            );
        }
        let content = match step {
            OnboardingStep::Agents => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(note(i18n::t!("settings.onboarding_agents_note")))
                // The list owns the heading ("Available AI Agents" / "AI Agents Available After
                // Setup").
                .child(self.agents_list(settings, false, cx))
                // If the user uses Ghostty, its terminal font and colors can be imported here
                // (O45, H14).
                .when(self.ghostty_config_present, |body| {
                    body.child(self.ghostty_import_row(cx))
                }),
            // On mac / Linux, use the same row as the settings page (which owns the heading and
            // description). On Windows, just show whether it exists.
            OnboardingStep::Command if cli_shim::supported() => self.cli_section(cx),
            OnboardingStep::Command => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(note(i18n::t!("settings.onboarding_command_note")))
                .child(self.windows_command_row()),
            OnboardingStep::Folder => {
                let folder =
                    match &self.onboarding_folder {
                        Some(path) => div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(
                                        path.file_name()
                                            .map(|name| name.to_string_lossy().to_string())
                                            .unwrap_or_else(|| path.display().to_string()),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(path.display().to_string())),
                            ),
                        None => div().text_size(px(12.)).text_color(theme.fg2).child(
                            SharedString::from(i18n::t!("settings.onboarding_folder_none")),
                        ),
                    };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(note(i18n::t!("settings.onboarding_folder_note")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(9.))
                            .bg(theme.bg2)
                            .border_1()
                            .border_color(theme.border)
                            .child(div().flex_1().min_w_0().child(folder))
                            .child(
                                div()
                                    .id("onboarding-pick-folder")
                                    .flex_none()
                                    .h(px(26.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(11.5))
                                    .text_color(theme.fg0)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg3))
                                    .child(SharedString::from(i18n::t!(
                                        "settings.onboarding_pick_folder"
                                    )))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_view, _, _window, cx| {
                                            cx.emit(SettingsViewEvent::PickProjectFolder);
                                        }),
                                    ),
                            ),
                    )
            }
        };
        // Primary button: filled accent when advancing gains something; outline when advancing
        // yields nothing (clickable but not recommended).
        let any_enabled = agent_catalog(cx)
            .agents()
            .iter()
            .any(|agent| settings.agent_enabled(agent.id()));
        let (primary_text, emphasized) = match step {
            OnboardingStep::Agents if any_enabled => (i18n::t!("settings.onboarding_next"), true),
            OnboardingStep::Agents => (i18n::t!("settings.onboarding_next_without_ai"), false),
            OnboardingStep::Command => (i18n::t!("settings.onboarding_next"), true),
            OnboardingStep::Folder if self.onboarding_folder.is_some() => {
                (i18n::t!("settings.get_started"), true)
            }
            OnboardingStep::Folder => (i18n::t!("settings.onboarding_start_without_folder"), false),
        };
        let primary = div()
            .id("onboarding-start")
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .h(px(38.))
            .rounded(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .when(emphasized, |button| {
                button
                    .bg(accent)
                    .text_color(theme.bg0)
                    .hover(|style| style.bg(accent.alpha(0.85)))
            })
            .when(!emphasized, |button| {
                button
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.fg1)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            })
            .child(SharedString::from(primary_text))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.advance_onboarding(cx)),
            );
        let footer = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .when(step.previous().is_some(), |footer| {
                footer.child(
                    div()
                        .id("onboarding-back")
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("settings.onboarding_back")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| {
                                if let Some(previous) = view.onboarding_step.previous() {
                                    view.onboarding_step = previous;
                                    cx.notify();
                                }
                            }),
                        ),
                )
            })
            .child(primary);
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .w_full()
            .max_w(px(680.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(i18n::t!("settings.welcome_title"))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("settings.welcome_sub"))),
                    ),
            )
            .child(steps)
            .child(content)
            .child(footer)
    }

    /// Step ② row on Windows: mycoder does not install `mycodercli` (the installer puts
    /// `mycodercli.cmd` on PATH), so just show whether it exists.
    fn windows_command_row(&self) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let status = if self.cli_shim_target.is_some() {
            div()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(accent.alpha(0.16))
                .text_size(px(11.))
                .text_color(accent)
                .child(SharedString::from(i18n::t!("settings.cli_installed_chip")))
        } else {
            div()
                .text_size(px(11.))
                .text_color(theme.fg1)
                .child(SharedString::from(i18n::t!(
                    "settings.onboarding_command_windows_missing"
                )))
        };
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(9.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("settings.cli_row_label"))),
            )
            .child(status)
    }

    /// Advance onboarding by one step (finish it if this was the last step).
    pub(crate) fn advance_onboarding(&mut self, cx: &mut Context<Self>) {
        match self.onboarding_step.next() {
            Some(next) => {
                self.onboarding_step = next;
                cx.notify();
            }
            None => self.finish_onboarding(cx),
        }
    }

    fn finish_onboarding(&mut self, cx: &mut Context<Self>) {
        let result = set_user_value(cx, "onboarded", serde_json::Value::Bool(true));
        self.report_save(result, cx);
        cx.emit(SettingsViewEvent::OnboardingCompleted);
        cx.notify();
    }
}
