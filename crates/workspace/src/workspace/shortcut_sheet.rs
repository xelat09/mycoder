//! shortcut_sheet — keyboard shortcut list overlay (⌘K⌘S).
//!
//! The **default keymap (`keymap_core::DEFAULT_KEYMAP_JSON`) is the single source of truth**. Parse it and enumerate
//! all `(context, key, action)` triples; format keys with `pretty_keystroke_for` (mac symbols / Windows spellings)
//! and look up display names via `COMMAND_REGISTRY` (workspace) plus `ACTION_LABELS` below (editor/agent/others).
//! Adding a key means editing the keymap, so the **list follows automatically** (no duplicate management).
//!
//! Nothing is executed here. The Command palette is command-first and executable; this is key-first and exhaustive.
//! UI layout follows UI-SPEC §7 (category in fg2 + name + key right-aligned).
//!
//! Show the currently effective bindings, overlaying the default and the user's keymap.json. Clicking a row lets you change
//! the binding (keybinding editor, O27, `keymap_editing`).

use crate::workspace::*;

/// Display names (i18n keys) for bound actions not in `COMMAND_REGISTRY`: editor/agent/others.
/// **Every bound action in the default keymap must have a label in the registry or here** (enforced by the test below).
const ACTION_LABELS: &[(&str, &str)] = &[
    // ── Editor: editing ──
    ("editor::Backspace", "key.backspace"),
    ("editor::Delete", "key.delete"),
    ("editor::Newline", "key.newline"),
    ("editor::InsertNewline", "key.insert_newline"),
    ("editor::Copy", "key.copy"),
    ("editor::Cut", "key.cut"),
    ("editor::Paste", "key.paste"),
    ("editor::Undo", "key.undo"),
    ("editor::Redo", "key.redo"),
    ("editor::DeleteWordBackward", "key.delete_word_backward"),
    ("editor::DeleteWordForward", "key.delete_word_forward"),
    ("editor::DeleteToLineStart", "key.delete_to_line_start"),
    ("editor::DeleteToLineEnd", "key.delete_to_line_end"),
    ("editor::DeleteLine", "key.delete_line"),
    ("editor::DuplicateLineUp", "key.duplicate_line_up"),
    ("editor::DuplicateLineDown", "key.duplicate_line_down"),
    ("editor::MoveLineUp", "key.move_line_up"),
    ("editor::MoveLineDown", "key.move_line_down"),
    ("editor::ToggleComment", "key.toggle_comment"),
    ("editor::TabIndent", "key.tab_indent"),
    ("editor::Indent", "key.indent"),
    ("editor::Outdent", "key.outdent"),
    ("editor::ToggleSoftWrap", "key.toggle_soft_wrap"),
    (
        "editor::ToggleRenderedMarkdown",
        "key.toggle_rendered_markdown",
    ),
    ("editor::ToggleSidePreview", "key.toggle_side_preview"),
    // ── Editor: navigation ──
    ("editor::MoveLeft", "key.move_left"),
    ("editor::MoveRight", "key.move_right"),
    ("editor::MoveUp", "key.move_up"),
    ("editor::MoveDown", "key.move_down"),
    ("editor::MoveWordLeft", "key.move_word_left"),
    ("editor::MoveWordRight", "key.move_word_right"),
    ("editor::MoveToLineStart", "key.move_line_start"),
    ("editor::MoveToLineEnd", "key.move_line_end"),
    ("editor::MoveToStart", "key.move_to_start"),
    ("editor::MoveToEnd", "key.move_to_end"),
    // ── Editor: selection and cursor ──
    ("editor::SelectAll", "key.select_all"),
    ("editor::SelectLeft", "key.select_left"),
    ("editor::SelectRight", "key.select_right"),
    ("editor::SelectUp", "key.select_up"),
    ("editor::SelectDown", "key.select_down"),
    ("editor::SelectWordLeft", "key.select_word_left"),
    ("editor::SelectWordRight", "key.select_word_right"),
    ("editor::SelectToLineStart", "key.select_to_line_start"),
    ("editor::SelectToLineEnd", "key.select_to_line_end"),
    ("editor::SelectToStart", "key.select_to_start"),
    ("editor::SelectToEnd", "key.select_to_end"),
    ("editor::SelectNext", "key.select_next"),
    ("editor::AddCursorAbove", "key.add_cursor_above"),
    ("editor::AddCursorBelow", "key.add_cursor_below"),
    ("editor::Cancel", "key.cancel"),
    // ── Explorer ──
    ("workspace::UndoFileOperation", "key.undo_file_operation"),
    // ── Scrolling (active in pane contexts, common UI) ──
    ("ui::ScrollPageUp", "key.scroll_page_up"),
    ("ui::ScrollPageDown", "key.scroll_page_down"),
    ("ui::ScrollLineUp", "key.scroll_line_up"),
    ("ui::ScrollLineDown", "key.scroll_line_down"),
    ("ui::ScrollToTop", "key.scroll_to_top"),
    ("ui::ScrollToBottom", "key.scroll_to_bottom"),
    // ── AI chat ──
    ("agent::SubmitPrompt", "key.submit_prompt"),
    ("agent::CloseActiveThread", "key.close_active_thread"),
    ("agent::FindInTranscript", "key.find_in_transcript"),
    ("agent::CycleAgent", "key.cycle_agent"),
    ("agent::CycleAgentBackward", "key.cycle_agent_backward"),
    ("agent::CycleVariant", "key.cycle_variant"),
    ("agent::CycleVariantBackward", "key.cycle_variant_backward"),
    ("agent::CycleMode", "key.cycle_mode"),
    ("agent::AgentSelector", "key.agent_selector"),
    ("agent::ModelSelector", "key.model_selector"),
    ("agent::VariantSelector", "key.variant_selector"),
    ("agent::ResumeSession", "key.resume_session"),
    // ── Terminal ──
    ("terminal::Copy", "key.terminal_copy"),
    ("terminal::Paste", "key.terminal_paste"),
    ("terminal::SelectAll", "key.terminal_select_all"),
    ("terminal::Clear", "key.terminal_clear"),
    ("terminal::Find", "key.terminal_find"),
    ("terminal::NewTab", "key.terminal_new_tab"),
    ("terminal::CloseTab", "key.terminal_close_tab"),
    ("terminal::Split", "key.terminal_split"),
    ("terminal::SplitDown", "key.terminal_split_down"),
    ("terminal::ZoomIn", "key.terminal_zoom_in"),
    ("terminal::ZoomOut", "key.terminal_zoom_out"),
    ("terminal::ZoomReset", "key.terminal_zoom_reset"),
    ("terminal::ScrollPageUp", "key.terminal_scroll_page_up"),
    ("terminal::ScrollPageDown", "key.terminal_scroll_page_down"),
    // ── Fleet (uses the same terms as the key table in FLEET §7) ──
    ("workspace::NewTask", "fleet.new_task"),
    ("workspace::StageOne", "fleet.stage_one"),
    ("workspace::StageTwo", "fleet.stage_two"),
    ("workspace::StageThree", "fleet.stage_three"),
    ("workspace::ToggleLineage", "fleet.lineage"),
    // ── Other (workspace / mycoder entries not in the registry) ──
    ("workspace::CommandPalette", "key.command_palette"),
    ("workspace::ControlNext", "key.control_next"),
    ("workspace::CleanupTask", "key.cleanup_task"),
    ("workspace::Minimize", "key.minimize"),
    ("workspace::Hide", "key.hide"),
    ("workspace::HideOthers", "key.hide_others"),
    ("workspace::ActivateProject1", "key.activate_project"),
    ("workspace::ActivateProject2", "key.activate_project"),
    ("workspace::ActivateProject3", "key.activate_project"),
    ("workspace::ActivateProject4", "key.activate_project"),
    ("workspace::ActivateProject5", "key.activate_project"),
    ("workspace::ActivateProject6", "key.activate_project"),
    ("workspace::ActivateProject7", "key.activate_project"),
    ("workspace::ActivateProject8", "key.activate_project"),
    ("workspace::ActivateProject9", "key.activate_project"),
    ("mycoder::Quit", "key.quit"),
];

/// Action name → display name. Prefer the registry, then the auxiliary table, then format the action name (fallback).
fn label_for_action(action: &str) -> SharedString {
    if let Some(entry) = COMMAND_REGISTRY
        .entries()
        .iter()
        .find(|entry| entry.action_name == action)
    {
        return SharedString::from(i18n::t!(entry.label_key));
    }
    if let Some((_, key)) = ACTION_LABELS.iter().find(|(name, _)| *name == action) {
        return SharedString::from(i18n::t!(key));
    }
    SharedString::from(prettify_action(action))
}

/// Keymap context predicate → section heading (i18n). Unknown contexts keep their context name.
fn section_label(context: &str) -> SharedString {
    let key = match context {
        "Editor" => Some("key.section_editor"),
        "AgentPanel" => Some("key.section_agent"),
        "FleetControl" => Some("key.section_control"),
        keymap_core::TERMINAL_CONTEXT => Some("key.section_terminal"),
        "Explorer" => Some("key.section_explorer"),
        "" => Some("key.section_global"),
        _ => None,
    };
    match key {
        Some(key) => SharedString::from(i18n::t!(key)),
        None => SharedString::from(context.to_string()),
    }
}

/// Fallback display name (`editor::MoveWordLeft` → `Move word left`), for actions without a label.
/// Not reached in normal operation (the test guarantees labels for all bound actions).
fn prettify_action(action: &str) -> String {
    let name = action.rsplit("::").next().unwrap_or(action);
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_uppercase() && index > 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

impl Workspace {
    /// ⌘K⌘S: open the shortcut list. Takes focus to receive Escape.
    pub(crate) fn open_shortcut_sheet(
        &mut self,
        _: &ShortcutSheet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.shortcut_sheet = Some(focus);
        // Re-read keymap.json on every open (to reflect manual edits, O27).
        self.overlays.keymap_editing = Some(super::keymap_editing::KeymapEditing::load(
            settings::user_keymap_path(cx),
        ));
        cx.notify();
    }

    pub(crate) fn close_shortcut_sheet(&mut self, cx: &mut Context<Self>) {
        // Drop all editing state (if waiting for a key, remove that listener too).
        self.overlays.keymap_editing = None;
        if self.overlays.shortcut_sheet.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn on_shortcut_sheet_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_shortcut_sheet(cx);
        }
    }

    /// Draw the shortcut list (only when open). Show the default keymap as tables grouped by section.
    /// Display name of a **key bound to an action** in the default keymap (`⌘⇧M` / `Ctrl+Shift+M`).
    /// Hard-coding keys in help text would silently drift from the keymap, so text should fetch them here.
    pub(crate) fn shortcut_label_for(action_name: &str) -> Option<String> {
        let platform = keymap_core::KeymapPlatform::current();
        keymap_core::parse(&keymap_core::default_keymap_json(platform))
            .ok()?
            .iter()
            .flat_map(|section| section.bindings.iter())
            .find(|(_, action)| action.as_str() == action_name)
            .map(|(key, _)| keymap_core::pretty_keystroke_for(platform, key))
    }

    pub(crate) fn render_shortcut_sheet(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let focus = self.overlays.shortcut_sheet.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let platform = keymap_core::KeymapPlatform::current();
        let os = keymap_core::os_shortcuts::Os::current();
        // Default + user's keymap.json (O27, currently effective bindings).
        let rows = self.keymap_rows();
        let editing = self.overlays.keymap_editing.as_ref();
        let capturing = editing.and_then(|editing| editing.capturing.clone());
        let can_edit =
            editing.is_some_and(|editing| editing.unreadable.is_none() && editing.path.is_some());

        let mut body = div()
            .id("shortcut-sheet-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.));
        let mut contexts: Vec<&str> = Vec::new();
        for row in &rows {
            if !contexts.contains(&row.context.as_str()) {
                contexts.push(row.context.as_str());
            }
        }
        for context in contexts {
            // Sort rows by display name for readability (the keymap is in keystroke order).
            let mut labeled: Vec<(SharedString, &keymap_core::user_keymap::ActionBinding)> = rows
                .iter()
                .filter(|row| row.context == context)
                .map(|row| (label_for_action(&row.action), row))
                .collect();
            labeled.sort_by(|left, right| left.0.cmp(&right.0));

            let mut group = div().flex().flex_col().gap(px(1.)).child(
                div()
                    .pt(px(8.))
                    .pb(px(3.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(section_label(context)),
            );
            for (label, row) in labeled {
                let waiting = capturing.as_ref().is_some_and(|(context, action)| {
                    *context == row.context && *action == row.action
                });
                let keys = if waiting {
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(accent)
                        .child(SharedString::from(i18n::t!("key.press_keys")))
                } else {
                    let text = if row.keys.is_empty() {
                        "—".to_string()
                    } else {
                        row.keys
                            .iter()
                            .map(|key| keymap_core::pretty_keystroke_for(platform, key))
                            .collect::<Vec<_>>()
                            .join("  ·  ")
                    };
                    div()
                        .flex_none()
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.))
                        .text_color(if row.customized { theme.fg0 } else { theme.fg2 })
                        .child(SharedString::from(text))
                };
                let id = SharedString::from(format!("keymap-row-{}-{}", row.context, row.action));
                let (context, action) = (row.context.clone(), row.action.clone());
                let mut line = div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .when(waiting, |line| line.bg(theme.bg2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.fg1)
                            .child(label),
                    );
                if row.customized && can_edit {
                    let (reset_context, reset_action) = (context.clone(), action.clone());
                    line = line.child(
                        div()
                            .id(SharedString::from(format!(
                                "keymap-reset-{}-{}",
                                row.context, row.action
                            )))
                            .flex_none()
                            .px(px(4.))
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0))
                            .tooltip(ui::Tooltip::text(i18n::t!("key.reset"), theme.clone()))
                            .child("↺")
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.reset_key_binding(&reset_context, &reset_action, cx);
                                }),
                            ),
                    );
                }
                // Keys intercepted by the OS (O27, H26): flag with ⚠ and a tooltip (they may not reach us).
                let os_conflict = row
                    .keys
                    .iter()
                    .find_map(|keys| keymap_core::os_shortcuts::os_shortcut(os, keys));
                if let Some(name) = os_conflict {
                    let feature = i18n::t!(&format!("key.os.{name}"));
                    line = line.child(
                        div()
                            .id(SharedString::from(format!(
                                "keymap-os-{}-{}",
                                row.context, row.action
                            )))
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.warn)
                            .child("⚠")
                            .tooltip(ui::Tooltip::text(
                                i18n::t!("key.os_conflict", "feature" => feature),
                                theme.clone(),
                            )),
                    );
                }
                line = line.child(keys);
                if can_edit {
                    line = line
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.start_key_capture(context.clone(), action.clone(), cx)
                            }),
                        );
                }
                group = group.child(line);
            }
            body = body.child(group);
        }

        // Confirm replacement and warn about unreadable keymap.json (a band below the heading).
        let banner = editing.and_then(|editing| {
            if let Some(pending) = &editing.pending {
                let taken: Vec<String> = pending
                    .taken
                    .iter()
                    .map(|(context, action)| {
                        format!("{}（{}）", label_for_action(action), section_label(context))
                    })
                    .collect();
                let text = i18n::t!(
                    "key.conflict",
                    "keys" => keymap_core::pretty_keystroke_for(platform, &pending.keystroke),
                    "actions" => taken.join(", ")
                );
                let button = |id: &'static str, label: String, primary: bool| {
                    div()
                        .id(id)
                        .flex_none()
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(if primary { accent } else { theme.border })
                        .text_size(px(11.5))
                        .text_color(if primary { accent } else { theme.fg1 })
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3))
                        .child(SharedString::from(label))
                };
                return Some(
                    div()
                        .mx(px(16.))
                        .mb(px(8.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.bg2)
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(theme.fg0)
                                .child(SharedString::from(text)),
                        )
                        .child(
                            button("keymap-keep", i18n::t!("key.keep"), false).on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    this.answer_pending_rebind(false, cx)
                                }),
                            ),
                        )
                        .child(
                            button("keymap-replace", i18n::t!("key.replace"), true).on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    this.answer_pending_rebind(true, cx)
                                }),
                            ),
                        )
                        .into_any_element(),
                );
            }
            editing.unreadable.as_ref().map(|error| {
                div()
                    .mx(px(16.))
                    .mb(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .text_size(px(12.))
                    .text_color(theme.warn)
                    .child(SharedString::from(
                        i18n::t!("key.unreadable", "error" => error),
                    ))
                    .into_any_element()
            })
        });

        let panel = div()
            .w(px(600.))
            .max_h(px(640.))
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .border_1()
            .border_color(accent)
            .rounded(px(12.))
            .overflow_hidden()
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(10.),
                gpui::hsla(0., 0., 0., 0.45),
            )
            .blur_radius(px(28.))])
            .track_focus(focus)
            .on_key_down(cx.listener(Self::on_shortcut_sheet_key_down))
            // Do not propagate clicks inside the panel to the background "close" handler.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.stop_propagation()),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(i18n::t!("key.sheet_title"))),
                            )
                            .when(
                                editing.is_some_and(|editing| editing.path.is_some()),
                                |row| {
                                    row.child(
                                        div()
                                            .id("keymap-open-json")
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme.fg2)
                                            .cursor_pointer()
                                            .hover(|style| style.text_color(theme.fg0))
                                            .child(SharedString::from(i18n::t!("key.open_keymap")))
                                            .on_mouse_down(
                                                gpui::MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    this.open_user_keymap(window, cx)
                                                }),
                                            ),
                                    )
                                },
                            ),
                    )
                    .when(can_edit, |header| {
                        header.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("key.sheet_hint"))),
                        )
                    }),
            )
            .children(banner)
            .child(body);

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.35))
                // Close on background click.
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_shortcut_sheet(cx)),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names of keys intercepted by the OS (O27, H26) are all retrievable (for ⚠ tooltips and toasts).
    #[test]
    fn every_os_shortcut_has_a_name() {
        for name in keymap_core::os_shortcuts::names() {
            assert!(i18n::has_key(&format!("key.os.{name}")), "key.os.{name}");
        }
    }

    /// **Every bound action** in the default keymap has a label in the registry or the auxiliary table (no fallback).
    /// If a key is added but its label is forgotten, this test fails, preventing raw action names in the list.
    #[test]
    fn every_bound_action_has_a_label() {
        let sections =
            keymap_core::parse(keymap_core::DEFAULT_KEYMAP_JSON).expect("default keymap parses");
        for section in &sections {
            for action in section.bindings.values() {
                let in_registry = COMMAND_REGISTRY
                    .entries()
                    .iter()
                    .any(|entry| entry.action_name == action);
                let in_table = ACTION_LABELS.iter().any(|(name, _)| name == action);
                assert!(
                    in_registry || in_table,
                    "no label for action `{action}` (add it to ACTION_LABELS)"
                );
            }
        }
    }

    /// Section headings map the five known contexts to i18n keys; unknown contexts keep their name.
    #[test]
    fn section_label_maps_known_contexts() {
        // This does not panic even if i18n is uninitialized (`t!` is expected to fall back on missing keys), but
        // here we only verify that unknown contexts are returned as is.
        assert_eq!(section_label("MysteryContext").as_ref(), "MysteryContext");
    }
}
