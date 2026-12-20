//! Settings › Preferences page (behavior, editor, chat, AI helpers).

use super::*;
use gpui::{Div, FontWeight, MouseButton};

/// Notification-sound segment (bundled cat meow → system sound → off). Both rows (Done and
/// Awaiting Input) use the same order, so a different sound can be assigned to each cue. Sounds with
/// no label show their id verbatim (so adding a new sound doesn't make it unselectable while waiting
/// for translations).
fn sound_options() -> Vec<(&'static str, String)> {
    let mut options: Vec<(&'static str, String)> = settings_core::SOUND_VOICES
        .iter()
        .map(|voice| {
            let label = match *voice {
                "nya" => i18n::t!("settings.sound_nya"),
                "nyaan" => i18n::t!("settings.sound_nyaan"),
                "mew" => i18n::t!("settings.sound_mew"),
                other => other.to_string(),
            };
            (*voice, label)
        })
        .collect();
    options.push(("system", i18n::t!("settings.sound_system")));
    options.push(("off", i18n::t!("settings.sound_off")));
    options
}

impl SettingsView {
    /// "Behavior & Editor" section (settings.json is the truth; this is just the control surface).
    pub(crate) fn preferences_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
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
                            .child(SharedString::from(i18n::t!("settings.prefs_heading"))),
                    )
                    .when(self.searching(), |heading| heading.hidden()),
            )
            .child(self.toggle_row(
                "submit_on_enter",
                0,
                i18n::t!("settings.pref_submit_on_enter"),
                Some(i18n::t!("settings.pref_submit_on_enter_sub")),
                settings.submit_on_enter,
                cx,
            ))
            .child(self.toggle_row(
                "soft_wrap",
                1,
                i18n::t!("settings.pref_soft_wrap"),
                Some(i18n::t!("settings.pref_soft_wrap_sub")),
                settings.soft_wrap,
                cx,
            ))
            .child(self.toggle_row(
                "format_on_save",
                2,
                i18n::t!("settings.pref_format_on_save"),
                None,
                settings.format_on_save,
                cx,
            ))
            // Preview tabs (O26). Value is `preview_tabs` in settings.json.
            .child(self.toggle_row(
                "preview_tabs",
                8,
                i18n::t!("settings.pref_preview_tabs"),
                Some(i18n::t!("settings.pref_preview_tabs_sub")),
                settings.preview_tabs,
                cx,
            ))
            // Auto save (O26). Value is `auto_save` in settings.json.
            .child(self.segmented_row_with(
                "auto_save",
                i18n::t!("settings.pref_auto_save"),
                None,
                &[
                    ("off", i18n::t!("settings.auto_save_off")),
                    ("focus_change", i18n::t!("settings.auto_save_focus_change")),
                    ("after_delay", i18n::t!("settings.auto_save_after_delay")),
                ],
                &settings.auto_save,
                false,
                cx,
            ))
            .child(self.toggle_row(
                "agent_auto_name",
                3,
                i18n::t!("settings.pref_agent_auto_name"),
                None,
                settings.agent_auto_name,
                cx,
            ))
            .child(self.toggle_row(
                "agent_prewarm",
                6,
                i18n::t!("settings.pref_agent_prewarm"),
                Some(i18n::t!("settings.pref_agent_prewarm_sub")),
                settings.agent_prewarm,
                cx,
            ))
            .child(self.toggle_row(
                "update_check",
                7,
                i18n::t!("settings.pref_update_check"),
                Some(i18n::t!("settings.pref_update_check_sub")),
                settings.update_check,
                cx,
            ))
            .child(self.toggle_row(
                "reduce_motion",
                5,
                i18n::t!("settings.pref_reduce_motion"),
                None,
                settings.reduce_motion,
                cx,
            ))
            .child(self.stepper_row(
                "font_size",
                i18n::t!("settings.pref_font_size"),
                settings.font_size as f64,
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.stepper_row(
                "tab_size",
                i18n::t!("settings.pref_tab_size"),
                settings.tab_size as f64,
                1.0,
                16.0,
                1.0,
                true,
                cx,
            ))
            // Terminal appearance (O25). Values are the `terminal_*` keys in settings.json (fonts
            // live only in JSON).
            .child(self.stepper_row(
                "terminal_font_size",
                i18n::t!("settings.pref_terminal_font_size"),
                f64::from(settings.terminal_font_size),
                // Use the same range as terminal_view's rounding (8–32). Keep it in step with the
                // editor's font size too.
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.number_choice_row(
                "terminal_scrollback",
                i18n::t!("settings.pref_terminal_scrollback"),
                None,
                &[
                    (
                        1_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "1,000"),
                    ),
                    (
                        10_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "10,000"),
                    ),
                    (
                        50_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "50,000"),
                    ),
                    (
                        100_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "100,000"),
                    ),
                ],
                i64::try_from(settings.terminal_scrollback).unwrap_or(i64::MAX),
                cx,
            ))
            .child(self.segmented_row_with(
                "terminal_cursor",
                i18n::t!("settings.pref_terminal_cursor"),
                None,
                &[
                    ("block", i18n::t!("settings.terminal_cursor_block")),
                    ("bar", i18n::t!("settings.terminal_cursor_bar")),
                    ("underline", i18n::t!("settings.terminal_cursor_underline")),
                ],
                &settings.terminal_cursor,
                false,
                cx,
            ))
            .child(self.terminal_color_scheme_row(settings, cx))
            .child(self.terminal_shell_row(settings, cx))
            // Floating terminal (⌃`) appearance and behavior (O25).
            .child(self.stepper_row(
                "terminal_float_opacity",
                i18n::t!("settings.pref_terminal_float_opacity"),
                settings.terminal_float_opacity.clamp(0.3, 1.0),
                0.3,
                1.0,
                0.1,
                false,
                cx,
            ))
            .child(self.toggle_row(
                "terminal_float_auto_hide",
                8,
                i18n::t!("settings.pref_terminal_float_auto_hide"),
                Some(i18n::t!("settings.pref_terminal_float_auto_hide_sub")),
                settings.terminal_float_auto_hide,
                cx,
            ))
            .child(self.ghostty_import_row(cx))
            .child(self.segmented_row_with(
                "sound_done",
                i18n::t!("settings.pref_sound_done"),
                None,
                &sound_options(),
                &settings.sound_done,
                true,
                cx,
            ))
            .child(self.segmented_row_with(
                "sound_waiting",
                i18n::t!("settings.pref_sound_waiting"),
                None,
                &sound_options(),
                &settings.sound_waiting,
                true,
                cx,
            ))
            // Notification sound volume (O13). Zero means silent.
            .child(self.stepper_row(
                "sound_volume",
                i18n::t!("settings.pref_sound_volume"),
                settings.sound_volume as f64,
                0.0,
                100.0,
                10.0,
                true,
                cx,
            ))
            .child(self.toggle_row(
                "system_notifications",
                7,
                i18n::t!("settings.pref_system_notifications"),
                Some(i18n::t!("settings.pref_system_notifications_sub")),
                settings.system_notifications,
                cx,
            ))
            // Confirm on ⌘Q / closing the last window (O4). Value is `confirm_quit` in settings.json.
            .child(self.segmented_row_with(
                "confirm_quit",
                i18n::t!("settings.pref_confirm_quit"),
                Some(i18n::t!("settings.pref_confirm_quit_sub")),
                &[
                    ("running", i18n::t!("settings.confirm_quit_running")),
                    ("never", i18n::t!("settings.confirm_quit_never")),
                ],
                &settings.confirm_quit,
                false,
                cx,
            ))
            // Prevent sleep while an agent is working (O13). Value is `keep_awake` in settings.json.
            // Only show on OSes with a way to do this (mac's caffeinate / Windows'
            // SetThreadExecutionState).
            .when(
                cfg!(any(target_os = "macos", target_os = "windows")),
                |group| {
                    group.child(self.segmented_row_with(
                        "keep_awake",
                        i18n::t!("settings.pref_keep_awake"),
                        None,
                        &[
                            ("working", i18n::t!("settings.keep_awake_working")),
                            ("off", i18n::t!("settings.keep_awake_off")),
                        ],
                        &settings.keep_awake,
                        false,
                        cx,
                    ))
                },
            )
            .child(self.segmented_row(
                "work_tabs_position",
                i18n::t!("settings.pref_tabs_position"),
                &[
                    ("top", i18n::t!("settings.tabs_position_top")),
                    ("left", i18n::t!("settings.tabs_position_left")),
                ],
                &settings.work_tabs_position,
                cx,
            ))
            .child(self.stepper_row_with_sub(
                "agent_idle_stop_minutes",
                i18n::t!("settings.pref_agent_idle_stop"),
                i18n::t!("settings.pref_agent_idle_stop_sub"),
                settings.agent_idle_stop_minutes as f64,
                0.0,
                240.0,
                5.0,
                cx,
            ))
            // Permission for `mycodercli terminal send` (typing into a terminal from the CLI).
            // Off by default (sent text is executed as-is). The `mycodercli` section is hidden on
            // OSes where the shim can't be installed, but sending uses IPC, so keep this here on
            // every OS.
            .child(self.toggle_row(
                "allow_terminal_send",
                7,
                i18n::t!("settings.pref_allow_terminal_send"),
                Some(i18n::t!("settings.pref_allow_terminal_send_sub")),
                settings.allow_terminal_send,
                cx,
            ))
            .child(self.chat_group(settings, cx))
            .child(self.oneshot_helpers_group(settings, cx))
    }
    /// Chat mode settings (`docs/CHAT.md` §2.2 / §4.1): storage location, auto-stop, custom
    /// instructions.
    fn chat_group(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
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
                .child(SharedString::from(label))
        };
        let directory = settings.chat.directory.trim().to_string();
        let directory_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(
                    "chat-directory-pick",
                    i18n::t!("settings.chat_directory_pick"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.pick_chat_directory(cx)),
                ),
            )
            .when(!directory.is_empty(), |row| {
                row.child(
                    small_button(
                        "chat-directory-reset",
                        i18n::t!("settings.chat_directory_reset"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            let result = set_nested_user_value(
                                cx,
                                "chat",
                                "directory",
                                serde_json::Value::String(String::new()),
                            );
                            view.report_save(result, cx);
                            cx.notify();
                        }),
                    ),
                )
            })
            .into_any_element();
        let idle = settings.chat.idle_stop_minutes as f64;
        let idle_button = |id: (&'static str, usize), glyph: &'static str, target: f64| {
            div()
                .id(id)
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(13.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(glyph)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        let result = set_nested_user_value(
                            cx,
                            "chat",
                            "idle_stop_minutes",
                            serde_json::json!(target as i64),
                        );
                        view.report_save(result, cx);
                        cx.notify();
                    }),
                )
        };
        let idle_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(idle_button(("chat-idle", 0), "−", (idle - 5.0).max(0.0)))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(theme.fg0)
                    .child(SharedString::from(format!("{}", idle as i64))),
            )
            .child(idle_button(("chat-idle", 1), "+", (idle + 5.0).min(240.0)))
            .into_any_element();
        let instructions = settings.chat.instructions.trim();
        let instructions_sub = if instructions.is_empty() {
            i18n::t!("settings.chat_instructions_none")
        } else {
            let head: String = instructions.chars().take(60).collect();
            if instructions.chars().count() > 60 {
                format!("{head}…")
            } else {
                head
            }
        };
        let instructions_control = small_button(
            "chat-instructions-edit",
            i18n::t!("settings.open_json_button"),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::OpenSettingsJson)),
        )
        .into_any_element();
        // Build rows first (so the match count is known while searching). If none match, drop the
        // whole group (O27).
        let hits_before = self.search_hits.get();
        let rows = [
            self.pref_row(
                i18n::t!("settings.chat_directory"),
                Some(if directory.is_empty() {
                    i18n::t!("settings.chat_directory_default")
                } else {
                    directory.clone()
                }),
                directory_control,
            ),
            self.pref_row(
                i18n::t!("settings.chat_idle_stop"),
                Some(i18n::t!("settings.chat_idle_stop_sub")),
                idle_control,
            ),
            self.pref_row(
                i18n::t!("settings.chat_instructions"),
                Some(instructions_sub),
                instructions_control,
            ),
        ];
        let empty = self.searching() && self.search_hits.get() == hits_before;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(14.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.chat_heading"))),
            )
            .children(rows)
            .when(empty, |group| group.hidden())
    }
    /// AI helpers use a per-agent one-shot shell template. Built-ins cover Claude Code, Codex and
    /// OpenCode; `oneshot_templates.<agent-id>` in settings.json replaces any of them (including
    /// custom agents), e.g. to pass `--model` or a faster command. The commit message follows
    /// Conventional Commits by default; `commit_message_prompt` in settings.json replaces it.
    fn oneshot_helpers_group(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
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
                .child(SharedString::from(label))
        };
        let overridden: Vec<String> = settings.oneshot_templates.keys().cloned().collect();
        let sub = if overridden.is_empty() {
            i18n::t!("settings.oneshot_helpers_sub")
        } else {
            i18n::t!(
                "settings.oneshot_helpers_overridden",
                "agents" => overridden.join(", ")
            )
        };
        let hits_before = self.search_hits.get();
        let group = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(14.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.oneshot_helpers_heading"
                    ))),
            )
            .child(
                self.pref_row_with_keywords(
                    &[
                        "oneshot_templates",
                        "commit_message_prompt",
                        "model",
                        "helper",
                        "commit",
                        "title",
                        "summary",
                    ],
                    i18n::t!("settings.oneshot_helpers_heading"),
                    Some(sub),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            small_button(
                                "oneshot-helpers-edit",
                                i18n::t!("settings.open_json_button"),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _, _window, cx| {
                                    cx.emit(SettingsViewEvent::OpenSettingsJson)
                                }),
                            ),
                        )
                        .when(!overridden.is_empty(), |row| {
                            row.child(
                                small_button(
                                    "oneshot-helpers-reset",
                                    i18n::t!("settings.oneshot_helpers_reset"),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, _, _, cx| {
                                        for id in &overridden {
                                            view.report_save(
                                                set_oneshot_template(cx, id, None),
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                        .into_any_element(),
                ),
            );
        let empty = self.searching() && self.search_hits.get() == hits_before;
        group.when(empty, |group| group.hidden())
    }
}
