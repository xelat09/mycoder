//! The "Command Line" section: install or remove the `mycodercli` shim (cli_shim crate).

use super::*;
use gpui::{Div, FontWeight, MouseButton};

impl SettingsView {
    // ── Command line (`mycodercli` shim, cli_shim crate) ───────────────────────────────

    /// Install/remove the `mycodercli` shim in the background. If /usr/local/bin isn't writable,
    /// cli_shim falls back to an admin dialog (osascript), so the UI thread never waits. The row's
    /// state is updated from the result.
    fn run_cli_shim_action(&mut self, install: bool, cx: &mut Context<Self>) {
        if self.cli_shim_busy {
            return; // prevent double clicks (avoid multiple dialogs)
        }
        // Dev.app's `mycodercli` points at the same /usr/local/bin as the regular mycoder, so don't
        // install or remove it.
        if paths::is_dev_bundle() {
            self.cli_shim_error = Some(i18n::t!("settings.dev_bundle_shared_install").into());
            cx.notify();
            return;
        }
        self.cli_shim_busy = true;
        self.cli_shim_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if install {
                        let binary = cli_shim::current_binary()?;
                        cli_shim::install(&binary)?;
                    } else {
                        cli_shim::uninstall()?;
                    }
                    Ok::<_, anyhow::Error>(cli_shim::installed_target())
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.cli_shim_busy = false;
                match result {
                    Ok(target) => view.cli_shim_target = target,
                    Err(error) => {
                        view.cli_shim_error = Some(SharedString::from(format!("{error:#}")))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Command Line" section: status and install/remove for the `mycodercli <path>` shim (like
    /// VSCode's "Shell Command: Install 'code' command in PATH"; installed to /usr/local/bin).
    pub(crate) fn cli_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let shim_path = cli_shim::shim_path().display().to_string();
        let sub = match &self.cli_shim_target {
            Some(target) => i18n::t!(
                "settings.cli_row_sub_installed",
                "path" => shim_path,
                "target" => target.display()
            ),
            None => i18n::t!("settings.cli_row_sub_missing", "path" => shim_path),
        };
        let action_button = |id: &'static str, text: String, install: bool| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(text))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.run_cli_shim_action(install, cx)),
                )
        };
        let control = if self.cli_shim_busy || self.checking_agents {
            div()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.cli_busy")))
                .into_any_element()
        } else if self.cli_shim_target.is_some() {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(accent.alpha(0.16))
                        .text_size(px(11.))
                        .text_color(accent)
                        .child(SharedString::from(i18n::t!("settings.cli_installed_chip"))),
                )
                .child(action_button(
                    "cli-shim-uninstall",
                    i18n::t!("settings.cli_uninstall_button"),
                    false,
                ))
                .into_any_element()
        } else {
            action_button(
                "cli-shim-install",
                i18n::t!("settings.cli_install_button"),
                true,
            )
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("settings.cli_heading"))),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("settings.cli_sub"))),
                    ),
            )
            .child(self.pref_row(i18n::t!("settings.cli_row_label"), Some(sub), control))
            .when_some(self.cli_shim_error.clone(), |element, error| {
                element.child(
                    div()
                        .px(px(12.))
                        .text_size(px(10.5))
                        .text_color(self.theme.err)
                        .child(error),
                )
            })
    }
}
