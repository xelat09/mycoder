//! Overrides for agent launches (O16, B07). The "Launch" row inside an opened Settings › AI Agents entry shows the current launch,
//! "Change…" writes `agent_servers.<id>` (settings.json) from the UI. "Reset to default" removes the entry.
//!
//! Two forms ([`settings_core::AgentServerSetting`]):
//! - **Add environment variables to the registry launch** (`registry`): the version and command stay as in the registry.
//! - **Launch with your own command** (`custom`): set the command, arguments (one per line), and environment variables entirely.
//!
//! Values are stored in plaintext in settings.json, so do not put secrets such as API keys there (a notice is shown). Takes effect on the next
//! agent launch.
//!
//! Agents added in Settings (H1, non-built-in ids) can be changed in the same dialog. Two differences:
//! "Remove" instead of "Reset to default" (deletes `agent_servers.<id>`, removing it from the list), and keeping
//! `name` even on save (clearing it reverts the list name to the id). An agent with its own command has no "add environment variables" form
//! (there is no registry launch to fall back to).

use super::*;
use crate::agents_page::releases_captain;
use crate::settings_global::write_user_file;
use gpui::Focusable as _;
use gpui::{Div, FontWeight, MouseButton, Role, Toggled};
use settings_core::{env_lines, parse_arg_lines, parse_env_lines, AgentServerSetting};

/// The dialog for editing a launch override.
pub(crate) struct LaunchEditor {
    pub(crate) agent_id: SharedString,
    pub(crate) agent_label: SharedString,
    /// Whether this is one of the 7 built-in agents (`false` = an agent added in Settings).
    pub(crate) builtin: bool,
    /// The list name of an added agent (kept even after saving).
    pub(crate) name: Option<String>,
    /// Whether the "add environment variables to the default launch" form is available (not available for agents added with their own command).
    pub(crate) registry_allowed: bool,
    /// `true` = launch with your own command (`custom`).
    pub(crate) custom: bool,
    pub(crate) command: Entity<EditorView>,
    pub(crate) args: Entity<EditorView>,
    pub(crate) env: Entity<EditorView>,
    pub(crate) error: Option<SharedString>,
}

/// Replace `agent_servers.<id>` entirely (`None` = restore the default launch). **Applied immediately and persisted**.
pub fn set_agent_server(
    cx: &mut App,
    agent_id: &str,
    setting: Option<&AgentServerSetting>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_agent_server(path, agent_id, setting)
    })
}

/// The current launch shown in the row (default / added environment variables / own command).
pub(crate) fn launch_summary(setting: Option<&AgentServerSetting>) -> String {
    match setting {
        None => i18n::t!("settings.launch_default"),
        Some(AgentServerSetting::Registry { env, .. }) if env.is_empty() => {
            i18n::t!("settings.launch_default")
        }
        Some(AgentServerSetting::Registry { env, .. }) => i18n::t!(
            "settings.launch_env",
            "names" => env.keys().cloned().collect::<Vec<_>>().join(", ")
        ),
        Some(AgentServerSetting::Custom { command, args, .. }) => {
            let mut line = command.clone();
            for arg in args {
                line.push(' ');
                line.push_str(arg);
            }
            i18n::t!("settings.launch_custom", "command" => line)
        }
    }
}

impl SettingsView {
    /// "Change…": put the current settings into the fields and open the dialog (focus the environment variables field).
    pub(crate) fn open_launch_editor(
        &mut self,
        agent_id: SharedString,
        agent_label: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = get(cx).agent_servers.get(agent_id.as_ref()).cloned();
        let builtin = acp_client::AGENTS
            .iter()
            .any(|agent| agent.id == agent_id.as_ref());
        let name = current
            .as_ref()
            .and_then(AgentServerSetting::name)
            .map(str::to_string)
            .filter(|_| !builtin);
        // Agents added with their own command have no fallback (registry launch).
        let registry_allowed =
            builtin || !matches!(current, Some(AgentServerSetting::Custom { .. }));
        let theme = self.theme.clone();
        let accent = self.accent;
        let field = |text: String, submit_on_enter: bool, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut view = EditorView::plain(theme.clone(), accent, submit_on_enter, cx);
                view.set_plain_text(&text, cx);
                view
            })
        };
        let (custom, command, args) = match &current {
            Some(AgentServerSetting::Custom { command, args, .. }) => {
                (true, command.clone(), args.join("\n"))
            }
            _ => (false, String::new(), String::new()),
        };
        let env = current
            .as_ref()
            .map(|setting| env_lines(setting.env()))
            .unwrap_or_default();
        let command = field(command, true, cx);
        cx.subscribe(&command, |view, _command, event, cx| {
            if matches!(event, editor_view::ComposerEvent::Submit) {
                view.save_launch_editor(cx);
            }
        })
        .detach();
        let args = field(args, false, cx);
        let env = field(env, false, cx);
        window.focus(&env.read(cx).focus_handle(cx), cx);
        self.launch_editor = Some(LaunchEditor {
            agent_id,
            agent_label,
            builtin,
            name,
            registry_allowed,
            custom,
            command,
            args,
            env,
            error: None,
        });
        cx.notify();
    }

    pub(crate) fn close_launch_editor(&mut self, cx: &mut Context<Self>) {
        if self.launch_editor.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn set_launch_custom(&mut self, custom: bool, cx: &mut Context<Self>) {
        if let Some(editor) = self.launch_editor.as_mut() {
            editor.custom = custom || !editor.registry_allowed;
            editor.error = None;
            cx.notify();
        }
    }

    /// Build the setting from the fields (`None` = no overrides = default launch). Errors include a reason.
    /// For added agents, keep the entry even with empty environment variables (clearing it removes it from the list).
    fn launch_editor_setting(&self, cx: &App) -> Result<Option<AgentServerSetting>, String> {
        let editor = self.launch_editor.as_ref().ok_or_else(String::new)?;
        let env = parse_env_lines(&editor.env.read(cx).plain_text())?;
        let name = editor.name.clone();
        if editor.custom {
            let command = editor.command.read(cx).plain_text().trim().to_string();
            if command.is_empty() {
                return Err(i18n::t!("settings.launch_command_missing"));
            }
            let args = parse_arg_lines(&editor.args.read(cx).plain_text());
            return Ok(Some(AgentServerSetting::Custom {
                name,
                command,
                args,
                env,
            }));
        }
        Ok((!editor.builtin || !env.is_empty())
            .then_some(AgentServerSetting::Registry { name, env }))
    }

    /// "Save": validate and write to settings.json. Close on success.
    pub(crate) fn save_launch_editor(&mut self, cx: &mut Context<Self>) {
        let setting = self.launch_editor_setting(cx);
        let Some(agent_id) = self
            .launch_editor
            .as_ref()
            .map(|editor| editor.agent_id.clone())
        else {
            return;
        };
        let result = setting.and_then(|setting| {
            set_agent_server(cx, &agent_id, setting.as_ref())
                .map_err(|error| save_failure_message(&error).to_string())
        });
        match result {
            Ok(()) => self.launch_editor = None,
            Err(error) => {
                if let Some(editor) = self.launch_editor.as_mut() {
                    editor.error = Some(SharedString::from(error));
                }
            }
        }
        cx.notify();
    }

    /// The row's "Reset to default": delete `agent_servers.<id>`.
    pub(crate) fn reset_agent_launch(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let result = set_agent_server(cx, agent_id, None);
        self.report_save(result, cx);
        cx.notify();
    }

    /// Remove in the background any binary deployed for a removed agent (`external_agents/binary/<id>`, H2-b).
    /// **Re-read settings.json just before deleting**; if the same id is still present, do not delete (it was re-added).
    /// `agent_servers` in a repository's `.mycoder/settings.json` is not read (`USER_ONLY_KEYS`), so even if
    /// written there it is unused. Only files placed by mycoder are removed
    /// ([`acp_client::deploy::remove_deployed`]; locations outside the install dir and symlink targets are untouched). If removal fails,
    /// notify the user (if the same version is added again, the existing install is simply reused).
    fn remove_agent_binaries(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(root) = self.agent_binary_root.clone() else {
            return;
        };
        let Some((user_path, project_dir)) = cx
            .try_global::<SettingsGlobal>()
            .map(|global| (global.user_path.clone(), global.project_dir.clone()))
        else {
            return;
        };
        let agent_id = agent_id.to_string();
        cx.spawn(async move |view, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let still_listed =
                        SettingsStore::load(user_path.as_deref(), project_dir.as_deref())
                            .settings()
                            .agent_servers
                            .contains_key(&agent_id);
                    if still_listed {
                        return Ok(None);
                    }
                    acp_client::deploy::remove_deployed(&root, &agent_id)
                        .map(Some)
                        .map_err(|error| (agent_id, error))
                })
                .await;
            if let Err((agent_id, error)) = outcome {
                let notified = view.update(cx, |_view, cx| {
                    cx.emit(SettingsViewEvent::Notice(SharedString::from(i18n::t!(
                        "settings.agent_remove_binary_failed",
                        "agent" => agent_id,
                        "reason" => error.to_string()
                    ))));
                });
                if let Err(error) = notified {
                    eprintln!("could not show the notice about a failed binary removal: {error:#}");
                }
            }
        })
        .detach();
    }

    /// "Remove" for an added agent: delete `agent_servers.<id>` (removes it from the list). Like the use/don't-use
    /// switch, no confirmation — if it was the default, the default returns to automatic (a name absent from the list is automatic, see
    /// [`crate::resolve_default_agent`]); if it was the Captain, the appointment is cleared.
    pub(crate) fn remove_custom_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let release = releases_captain(&get(cx), &agent_catalog(cx), agent_id);
        let result = set_agent_server(cx, agent_id, None);
        let removed = result.is_ok();
        self.report_save(result, cx);
        if removed {
            if release {
                self.release_captain(cx);
            }
            self.remove_agent_binaries(agent_id, cx);
        }
        cx.notify();
    }

    /// The "Launch" row inside an opened entry: current launch + "Change…" (plus "Reset to default" for built-ins only when an override exists).
    /// Added agents (`removable`) show "Remove" instead of "Reset to default".
    pub(crate) fn launch_controls(
        &self,
        index: usize,
        agent_id: SharedString,
        agent_label: SharedString,
        removable: bool,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let current = settings.agent_servers.get(agent_id.as_ref());
        let link = |id: (&'static str, usize), label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .flex_none()
                .whitespace_nowrap()
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .text_color(theme.fg1)
                    .child(SharedString::from(launch_summary(current))),
            )
            .child({
                let (agent_id, agent_label) = (agent_id.clone(), agent_label.clone());
                let key_id = agent_id.clone();
                let key_label = agent_label.clone();
                let focused = self.focus_run(move |view, window, cx| {
                    view.open_launch_editor(key_id.clone(), key_label.clone(), window, cx)
                });
                self.focus_ring(
                    focused,
                    link(("launch-edit", index), i18n::t!("settings.launch_edit")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        view.open_launch_editor(agent_id.clone(), agent_label.clone(), window, cx)
                    }),
                )
            })
            .when(!removable && current.is_some(), |line| {
                let agent_id = agent_id.clone();
                let key_id = agent_id.clone();
                let focused =
                    self.focus_run(move |view, _, cx| view.reset_agent_launch(&key_id, cx));
                line.child(
                    self.focus_ring(
                        focused,
                        link(("launch-reset", index), i18n::t!("settings.launch_reset")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.reset_agent_launch(&agent_id, cx)
                        }),
                    ),
                )
            })
            .when(removable, |line| {
                let key_id = agent_id.clone();
                let focused =
                    self.focus_run(move |view, _, cx| view.remove_custom_agent(&key_id, cx));
                line.child(
                    self.focus_ring(
                        focused,
                        link(("agent-remove", index), i18n::t!("settings.agent_remove")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.remove_custom_agent(&agent_id, cx)
                        }),
                    ),
                )
            })
    }

    /// The launch override dialog (over the Settings surface, centered, width 520).
    pub(crate) fn render_launch_editor(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let editor = self.launch_editor.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent;
        let chip = |id: &'static str, label: String, chosen: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_toggled(if chosen {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex_none()
                .px(px(9.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.5))
                .cursor_pointer()
                .when(chosen, |chip| chip.bg(theme.bg3).text_color(theme.fg0))
                .when(!chosen, |chip| {
                    chip.border_1()
                        .border_color(theme.border)
                        .text_color(theme.fg1)
                        .hover(|style| style.text_color(theme.fg0))
                })
                .child(SharedString::from(label))
        };
        let field = |label: String, input: Entity<EditorView>, height: f32| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .h(px(height))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.bg0)
                        .overflow_hidden()
                        .child(input),
                )
        };
        let button = |id: &'static str, label: String, primary: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .px(px(13.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if primary { accent } else { theme.border })
                .bg(if primary {
                    accent.alpha(0.16)
                } else {
                    theme.bg1
                })
                .text_size(px(12.))
                .text_color(if primary { accent } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(SharedString::from(label))
        };
        let custom = editor.custom;
        let card = div()
            .id("launch-editor-dialog")
            .role(Role::Dialog)
            .aria_label(i18n::t!(
                "settings.launch_title",
                "agent" => editor.agent_label.as_ref()
            ))
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_key_down(
                cx.listener(|view, event: &gpui::KeyDownEvent, _window, cx| {
                    if event.keystroke.key.as_str() == "escape" {
                        view.close_launch_editor(cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!(
                        "settings.launch_title",
                        "agent" => editor.agent_label.as_ref()
                    ))),
            )
            .when(editor.registry_allowed, |card| {
                card.child(
                    div()
                        .flex()
                        .gap(px(4.))
                        .child({
                            let focused =
                                self.focus_run(|view, _, cx| view.set_launch_custom(false, cx));
                            self.focus_ring(
                                focused,
                                chip(
                                    "launch-registry",
                                    i18n::t!("settings.launch_mode_registry"),
                                    !custom,
                                ),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| {
                                    view.set_launch_custom(false, cx)
                                }),
                            )
                        })
                        .child({
                            let focused =
                                self.focus_run(|view, _, cx| view.set_launch_custom(true, cx));
                            self.focus_ring(
                                focused,
                                chip(
                                    "launch-custom",
                                    i18n::t!("settings.launch_mode_custom"),
                                    custom,
                                ),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| {
                                    view.set_launch_custom(true, cx)
                                }),
                            )
                        }),
                )
            })
            .when(custom, |card| {
                card.child(field(
                    i18n::t!("settings.launch_command"),
                    editor.command.clone(),
                    30.,
                ))
                .child(field(
                    i18n::t!("settings.launch_args"),
                    editor.args.clone(),
                    64.,
                ))
            })
            .child(field(
                i18n::t!("settings.launch_env_field"),
                editor.env.clone(),
                88.,
            ))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.launch_note"))),
            )
            .when_some(editor.error.clone(), |card, error| {
                card.child(div().text_size(px(11.5)).text_color(theme.err).child(error))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child({
                        let focused = self.focus_run(|view, _, cx| view.close_launch_editor(cx));
                        self.focus_ring(
                            focused,
                            button("launch-cancel", i18n::t!("settings.launch_cancel"), false),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.close_launch_editor(cx)),
                        )
                    })
                    .child({
                        let focused = self.focus_run(|view, _, cx| view.save_launch_editor(cx));
                        self.focus_ring(
                            focused,
                            button("launch-save", i18n::t!("settings.launch_save"), true),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.save_launch_editor(cx)),
                        )
                    }),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.close_launch_editor(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}
