//! shortcut_sheet — keyboard shortcut list overlay (⌘K⌘S).
//!
//! The **keymap (`keymap_core`) is the single source of truth**. Enumerate all effective
//! `(context, key, action)` rows (the platform defaults with the user's keymap.json laid over
//! them); format keys with `pretty_keystroke_for` (mac symbols / Windows spellings) and look up
//! display names via `COMMAND_REGISTRY` plus `ACTION_LABELS` (both in `commands.rs`).
//! Adding a key means editing the keymap, so the **list follows automatically** (no duplicate management).
//!
//! Nothing is executed here. The Command palette is command-first and executable; this is key-first and exhaustive.
//! UI layout follows UI-SPEC §7 (category in fg2 + name + key right-aligned).
//!
//! The filter field is a one-line IME-aware `EditorView::plain` (like the settings search): text is
//! matched against the action name, its label, the context and the bound keys. Clicking a row lets
//! you change the binding (keybinding editor, O27, `keymap_editing`).

use crate::workspace::*;
use keymap_core::user_keymap::ActionBinding;

/// Filter state of the shortcut list: the IME-aware input, the committed query and the
/// subscription that mirrors the input into `query` (dropped with the sheet).
pub(crate) struct ShortcutFilter {
    pub(crate) input: Entity<EditorView>,
    /// Committed text (never mid-composition, so the list does not jump while typing romaji).
    pub(crate) query: String,
    _subscription: Subscription,
}

/// Rows matching every whitespace-separated term of `query` (case-insensitive) in the action
/// name, its display label, the context (raw or heading) or a bound key (raw or pretty). An empty
/// query keeps everything, and the order (therefore the context grouping) is preserved.
pub(crate) fn filter_binding_rows(
    rows: &[ActionBinding],
    query: &str,
    platform: keymap_core::KeymapPlatform,
) -> Vec<ActionBinding> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|row| {
            let mut haystack = vec![
                row.action.to_lowercase(),
                label_for_action(&row.action).to_lowercase(),
                row.context.to_lowercase(),
                section_label(&row.context).to_lowercase(),
            ];
            for key in &row.keys {
                haystack.push(key.to_lowercase());
                haystack.push(keymap_core::pretty_keystroke_for(platform, key).to_lowercase());
            }
            terms
                .iter()
                .all(|term| haystack.iter().any(|text| text.contains(term.as_str())))
        })
        .cloned()
        .collect()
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
        self.overlays.shortcut_sheet = Some(focus);
        // Re-read keymap.json on every open (to reflect manual edits, O27).
        self.overlays.keymap_editing = Some(super::keymap_editing::KeymapEditing::load(
            settings::user_keymap_path(cx),
        ));
        // The filter is a real IME-aware input (like the settings search): composition and
        // Escape are handled by the editor instead of raw key events.
        let theme = self.theme.clone();
        let accent = self.accent();
        let input = cx.new(|cx| EditorView::plain(theme, accent, true, cx));
        let subscription = cx.observe(&input, |workspace, input, cx| {
            workspace.on_shortcut_filter_changed(&input, cx)
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.overlays.shortcut_filter = Some(ShortcutFilter {
            input,
            query: String::new(),
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(crate) fn close_shortcut_sheet(&mut self, cx: &mut Context<Self>) {
        // Drop all editing and filter state (if waiting for a key, remove that listener too).
        self.overlays.keymap_editing = None;
        self.overlays.shortcut_filter = None;
        if self.overlays.shortcut_sheet.take().is_some() {
            cx.notify();
        }
    }

    /// The filter field changed (typing, paste, undo, composition). While composing, keep the
    /// last committed query (so the list does not jump mid-romaji); ignore unchanged text.
    fn on_shortcut_filter_changed(&mut self, input: &Entity<EditorView>, cx: &mut Context<Self>) {
        let Some(filter) = self.overlays.shortcut_filter.as_mut() else {
            return;
        };
        let view = input.read(cx);
        if view.has_marked_text() {
            return;
        }
        let query = view.first_line_text();
        if filter.query != query {
            filter.query = query;
            cx.notify();
        }
    }

    /// Whether the filter is mid-composition (then Escape cancels the IME, not the sheet).
    fn shortcut_filter_composing(&self, cx: &App) -> bool {
        self.overlays
            .shortcut_filter
            .as_ref()
            .is_some_and(|filter| filter.input.read(cx).has_marked_text())
    }

    /// Rows shown in the sheet: the effective keymap, narrowed by the filter field.
    pub(crate) fn shortcut_sheet_rows(&self) -> Vec<ActionBinding> {
        let query = self
            .overlays
            .shortcut_filter
            .as_ref()
            .map(|filter| filter.query.as_str())
            .unwrap_or("");
        filter_binding_rows(
            &self.keymap_rows(),
            query,
            keymap_core::KeymapPlatform::current(),
        )
    }

    pub(crate) fn on_shortcut_sheet_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" && !self.shortcut_filter_composing(cx) {
            self.close_shortcut_sheet(cx);
        }
    }

    /// Display name of a **key bound to an action** in the effective keymap (`⌘⇧M` / `Ctrl+Shift+M`).
    /// Hard-coding keys in help text would silently drift from the keymap, so text should fetch them here.
    pub(crate) fn shortcut_label_for(action_name: &str, cx: &App) -> Option<String> {
        let key = display_key_for_action(&effective_binding_rows(cx), action_name)?;
        Some(keymap_core::pretty_keystroke_for(
            keymap_core::KeymapPlatform::current(),
            &key,
        ))
    }

    /// Draw the shortcut list (only when open): the effective keymap as tables grouped by section.
    pub(crate) fn render_shortcut_sheet(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let focus = self.overlays.shortcut_sheet.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let platform = keymap_core::KeymapPlatform::current();
        let os = keymap_core::os_shortcuts::Os::current();
        // Default + user's keymap.json (O27, currently effective bindings), narrowed by the filter.
        let rows = self.shortcut_sheet_rows();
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
        if rows.is_empty() {
            body = body.child(
                div()
                    .pt(px(16.))
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("key.filter_none"))),
            );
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
            // Esc from the filter field (editor::Cancel), unless the IME is composing.
            .on_action(cx.listener(|this, _: &editor_view::Cancel, _window, cx| {
                if !this.shortcut_filter_composing(cx) {
                    this.close_shortcut_sheet(cx);
                }
            }))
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
                    .child(self.render_shortcut_filter(cx))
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

    /// The filter field: one-line IME-aware input with a search icon and a placeholder.
    fn render_shortcut_filter(&self, cx: &App) -> impl IntoElement {
        let theme = self.theme.clone();
        let input = self
            .overlays
            .shortcut_filter
            .as_ref()
            .map(|filter| filter.input.clone());
        // Empty means the field itself is empty (so the placeholder does not cover IME composition).
        let empty = input
            .as_ref()
            .is_none_or(|input| input.read(cx).buffer().len_bytes() == 0);
        let placeholder = i18n::t!("key.filter_placeholder");
        div()
            .id("shortcut-filter")
            .role(gpui::Role::SearchInput)
            .aria_label(placeholder.clone())
            .aria_placeholder(placeholder.clone())
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .cursor(gpui::CursorStyle::IBeam)
            .child(
                svg()
                    .path("icons/search.svg")
                    .size(px(13.))
                    .flex_none()
                    .text_color(theme.fg2),
            )
            .map(|field| match input {
                Some(input) => field.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(20.))
                        .overflow_hidden()
                        .child(input)
                        .when(empty, |text| {
                            text.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .pl(px(4.))
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .text_size(px(11.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(placeholder)),
                            )
                        }),
                ),
                None => field,
            })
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

    /// `ACTION_LABELS` is the fallback for actions outside the registry, so a duplicate row is unreachable.
    #[test]
    fn action_labels_do_not_duplicate_the_registry() {
        for (action, _) in ACTION_LABELS {
            assert!(
                !COMMAND_REGISTRY
                    .entries()
                    .iter()
                    .any(|entry| entry.action_name == *action),
                "`{action}` is in COMMAND_REGISTRY; remove its ACTION_LABELS row"
            );
        }
    }

    /// Section headings map the five known contexts to i18n keys; unknown contexts keep their name.
    #[test]
    fn section_label_maps_known_contexts() {
        // This does not panic even if i18n is uninitialized (`t!` is expected to fall back on missing keys), but
        // here we only verify that unknown contexts are returned as is.
        assert_eq!(section_label("MysteryContext").as_ref(), "MysteryContext");
    }

    /// Temp project + settings with the sheet open; `keymap` (when given) is written as keymap.json first.
    fn sheet_workspace<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
        keymap: Option<&str>,
    ) -> (PathBuf, Entity<Workspace>, &'a mut gpui::VisualTestContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_shortcut_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
        if let Some(keymap) = keymap {
            std::fs::write(root.join("keymap.json"), keymap).unwrap();
        }
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_shortcut_sheet(&ShortcutSheet, window, cx);
        });
        (root, workspace, cx)
    }

    /// What the sheet shows comes from the effective keymap (defaults + the user's keymap.json).
    #[gpui::test]
    fn user_keymap_override_changes_the_displayed_binding(cx: &mut gpui::TestAppContext) {
        let sections = keymap_core::parse(&keymap_core::default_keymap_json(
            keymap_core::KeymapPlatform::current(),
        ))
        .expect("default keymap");
        let default_key = sections
            .iter()
            .flat_map(|section| section.bindings.iter())
            .find(|(_, action)| action.as_str() == "workspace::FileFinder")
            .map(|(key, _)| key.clone())
            .expect("File: Open is bound");
        let keymap = format!(
            r#"[{{ "context": "", "bindings": {{ "{default_key}": "workspace::ProjectSwitcher" }} }}]"#
        );
        let (root, workspace, cx) = sheet_workspace(cx, "override", Some(&keymap));
        workspace.update_in(cx, |workspace, _window, _cx| {
            let rows = workspace.shortcut_sheet_rows();
            let row = |action: &str| {
                rows.iter()
                    .find(|row| row.context.is_empty() && row.action == action)
                    .unwrap_or_else(|| panic!("row for {action}"))
            };
            assert!(!row("workspace::FileFinder").keys.contains(&default_key));
            assert!(row("workspace::ProjectSwitcher")
                .keys
                .contains(&default_key));
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Typing in the filter field narrows the rows (action, context or key); clearing restores them.
    #[gpui::test]
    fn typing_in_the_sheet_filter_narrows_the_rows(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = sheet_workspace(cx, "filter", None);
        let rows = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.shortcut_sheet_rows())
        };
        let all = rows(cx);
        let filter = workspace.read_with(cx, |workspace, _| {
            workspace
                .overlays
                .shortcut_filter
                .as_ref()
                .expect("filter field")
                .input
                .clone()
        });
        // Type through the real IME-aware field, then let the observer copy the committed text.
        filter.update(cx, |filter, cx| filter.set_plain_text("fleet", cx));
        cx.run_until_parked();
        let narrowed = rows(cx);
        assert!(!narrowed.is_empty());
        assert!(narrowed.len() < all.len());
        assert!(narrowed
            .iter()
            .any(|row| row.action == "workspace::ToggleFleet"));
        assert!(narrowed.iter().any(|row| row.context == "FleetControl"));
        let platform = keymap_core::KeymapPlatform::current();
        for row in &narrowed {
            let mut haystack = format!(
                "{} {} {} {}",
                row.action,
                label_for_action(&row.action),
                row.context,
                section_label(&row.context)
            )
            .to_lowercase();
            for key in &row.keys {
                haystack.push_str(&key.to_lowercase());
                haystack.push_str(&keymap_core::pretty_keystroke_for(platform, key).to_lowercase());
            }
            assert!(haystack.contains("fleet"), "{row:?} matches the filter");
        }
        filter.update(cx, |filter, cx| filter.set_plain_text("", cx));
        cx.run_until_parked();
        assert_eq!(rows(cx).len(), all.len());

        // IME composition (marked text) is not applied to the filter until it is committed.
        use gpui::EntityInputHandler as _;
        cx.update(|window, cx| {
            filter.update(cx, |filter, cx| {
                filter.replace_and_mark_text_in_range(None, "ふ", None, window, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(rows(cx).len(), all.len(), "no filtering mid-composition");
        cx.update(|window, cx| {
            filter.update(cx, |filter, cx| {
                filter.replace_text_in_range(Some(0..1), "ふ", window, cx)
            })
        });
        cx.run_until_parked();
        assert!(
            rows(cx).len() < all.len(),
            "the committed composition filters"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
