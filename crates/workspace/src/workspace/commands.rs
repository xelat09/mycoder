use gpui::{App, SharedString};
use keymap_core::user_keymap::ActionBinding;

#[derive(Clone, Copy)]
pub(crate) struct CommandEntry {
    pub(crate) label_key: &'static str,
    pub(crate) action_name: &'static str,
}

/// Registration boundary for the Command palette. Separates the mapping from action ids to
/// display keys from the shell itself.
pub(crate) struct CommandRegistry;

impl CommandRegistry {
    pub(crate) fn entries(&self) -> &'static [CommandEntry] {
        &[
            CommandEntry {
                label_key: "cmd.file_finder",
                action_name: "workspace::FileFinder",
            },
            CommandEntry {
                label_key: "cmd.save_active",
                action_name: "workspace::SaveActive",
            },
            CommandEntry {
                label_key: "cmd.close_tab",
                action_name: "workspace::CloseTab",
            },
            CommandEntry {
                label_key: "cmd.restore_closed_tab",
                action_name: "workspace::RestoreClosedTab",
            },
            CommandEntry {
                label_key: "cmd.project_switcher",
                action_name: "workspace::ProjectSwitcher",
            },
            CommandEntry {
                label_key: "cmd.next_project",
                action_name: "workspace::NextProject",
            },
            CommandEntry {
                label_key: "cmd.prev_project",
                action_name: "workspace::PrevProject",
            },
            CommandEntry {
                label_key: "cmd.new_window",
                action_name: "workspace::NewWindow",
            },
            CommandEntry {
                label_key: "cmd.buffer_search",
                action_name: "workspace::BufferSearch",
            },
            CommandEntry {
                label_key: "cmd.buffer_replace",
                action_name: "workspace::BufferReplace",
            },
            CommandEntry {
                label_key: "cmd.project_search",
                action_name: "workspace::ProjectSearch",
            },
            CommandEntry {
                label_key: "cmd.find_references",
                action_name: "workspace::FindReferences",
            },
            CommandEntry {
                label_key: "cmd.go_to_line",
                action_name: "workspace::GoToLine",
            },
            CommandEntry {
                label_key: "cmd.go_to_definition",
                action_name: "workspace::GoToDefinition",
            },
            CommandEntry {
                label_key: "cmd.navigate_back",
                action_name: "workspace::NavigateBack",
            },
            CommandEntry {
                label_key: "cmd.navigate_forward",
                action_name: "workspace::NavigateForward",
            },
            CommandEntry {
                label_key: "cmd.outline_symbols",
                action_name: "workspace::OutlineSymbols",
            },
            CommandEntry {
                label_key: "cmd.workspace_symbols",
                action_name: "workspace::WorkspaceSymbols",
            },
            CommandEntry {
                label_key: "cmd.next_diagnostic",
                action_name: "workspace::NextDiagnostic",
            },
            CommandEntry {
                label_key: "cmd.prev_diagnostic",
                action_name: "workspace::PrevDiagnostic",
            },
            CommandEntry {
                label_key: "cmd.diagnostics_panel",
                action_name: "workspace::DiagnosticsPanel",
            },
            CommandEntry {
                label_key: "cmd.format",
                action_name: "workspace::Format",
            },
            CommandEntry {
                label_key: "cmd.rename",
                action_name: "workspace::Rename",
            },
            CommandEntry {
                label_key: "cmd.tools_launcher",
                action_name: "workspace::ToolsLauncher",
            },
            CommandEntry {
                label_key: "cmd.inline_edit",
                action_name: "workspace::InlineEdit",
            },
            CommandEntry {
                label_key: "cmd.trigger_completion",
                action_name: "workspace::TriggerCompletion",
            },
            CommandEntry {
                label_key: "cmd.show_hover",
                action_name: "workspace::ShowHover",
            },
            CommandEntry {
                label_key: "cmd.open_diff",
                action_name: "workspace::OpenDiff",
            },
            CommandEntry {
                label_key: "cmd.open_review",
                action_name: "workspace::OpenReview",
            },
            CommandEntry {
                label_key: "cmd.next_hunk",
                action_name: "workspace::NextHunk",
            },
            CommandEntry {
                label_key: "cmd.prev_hunk",
                action_name: "workspace::PrevHunk",
            },
            CommandEntry {
                label_key: "cmd.next_search_match",
                action_name: "workspace::NextSearchMatch",
            },
            CommandEntry {
                label_key: "cmd.prev_search_match",
                action_name: "workspace::PrevSearchMatch",
            },
            CommandEntry {
                label_key: "cmd.theme_selector",
                action_name: "workspace::ThemeSelector",
            },
            CommandEntry {
                label_key: "cmd.project_color",
                action_name: "workspace::ProjectColor",
            },
            CommandEntry {
                label_key: "cmd.zoom_in",
                action_name: "workspace::ZoomIn",
            },
            CommandEntry {
                label_key: "cmd.zoom_out",
                action_name: "workspace::ZoomOut",
            },
            CommandEntry {
                label_key: "cmd.zoom_reset",
                action_name: "workspace::ZoomReset",
            },
            CommandEntry {
                label_key: "cmd.toggle_terminal",
                action_name: "workspace::ToggleTerminal",
            },
            CommandEntry {
                label_key: "cmd.new_terminal_tab",
                action_name: "workspace::NewTerminalTab",
            },
            CommandEntry {
                label_key: "cmd.move_terminal_to_editor",
                action_name: "workspace::MoveTerminalToEditor",
            },
            CommandEntry {
                label_key: "cmd.toggle_floating_terminal",
                action_name: "workspace::ToggleFloatingTerminal",
            },
            CommandEntry {
                label_key: "cmd.resolve_conflict_ours",
                action_name: "workspace::ResolveConflictOurs",
            },
            CommandEntry {
                label_key: "cmd.resolve_conflict_theirs",
                action_name: "workspace::ResolveConflictTheirs",
            },
            CommandEntry {
                label_key: "cmd.resolve_conflict_both",
                action_name: "workspace::ResolveConflictBoth",
            },
            CommandEntry {
                label_key: "cmd.next_conflict",
                action_name: "workspace::NextConflict",
            },
            CommandEntry {
                label_key: "cmd.abort_merge_or_rebase",
                action_name: "workspace::AbortMergeOrRebase",
            },
            CommandEntry {
                label_key: "cmd.show_conflict_side_by_side",
                action_name: "workspace::ShowConflictSideBySide",
            },
            CommandEntry {
                label_key: "cmd.toggle_git_panel",
                action_name: "workspace::ToggleGitPanel",
            },
            CommandEntry {
                label_key: "cmd.toggle_todo_board",
                action_name: "workspace::ToggleTodoBoard",
            },
            CommandEntry {
                label_key: "cmd.toggle_fleet",
                action_name: "workspace::ToggleFleet",
            },
            CommandEntry {
                label_key: "cmd.new_task",
                action_name: "workspace::NewTask",
            },
            CommandEntry {
                label_key: "cmd.stage_one",
                action_name: "workspace::StageOne",
            },
            CommandEntry {
                label_key: "cmd.stage_two",
                action_name: "workspace::StageTwo",
            },
            CommandEntry {
                label_key: "cmd.stage_three",
                action_name: "workspace::StageThree",
            },
            CommandEntry {
                label_key: "cmd.toggle_lineage",
                action_name: "workspace::ToggleLineage",
            },
            CommandEntry {
                label_key: "cmd.control_next",
                action_name: "workspace::ControlNext",
            },
            CommandEntry {
                label_key: "cmd.toggle_chat",
                action_name: "workspace::ToggleChat",
            },
            CommandEntry {
                label_key: "cmd.new_chat",
                action_name: "workspace::NewChat",
            },
            CommandEntry {
                label_key: "cmd.focus_captain",
                action_name: "workspace::FocusCaptain",
            },
            CommandEntry {
                label_key: "cmd.toggle_agent_full_screen",
                action_name: "workspace::ToggleAgentFullScreen",
            },
            CommandEntry {
                label_key: "cmd.split_right",
                action_name: "workspace::SplitRight",
            },
            CommandEntry {
                label_key: "cmd.new_thread",
                action_name: "workspace::NewThread",
            },
            CommandEntry {
                label_key: "cmd.new_thread_claude",
                action_name: "workspace::NewThreadClaudeCode",
            },
            CommandEntry {
                label_key: "cmd.new_thread_codex",
                action_name: "workspace::NewThreadCodex",
            },
            CommandEntry {
                label_key: "cmd.new_thread_copilot",
                action_name: "workspace::NewThreadCopilot",
            },
            CommandEntry {
                label_key: "cmd.new_thread_qwen",
                action_name: "workspace::NewThreadQwenCode",
            },
            CommandEntry {
                label_key: "cmd.new_thread_opencode",
                action_name: "workspace::NewThreadOpenCode",
            },
            CommandEntry {
                label_key: "cmd.new_thread_kimi",
                action_name: "workspace::NewThreadKimi",
            },
            CommandEntry {
                label_key: "cmd.new_thread_grok",
                action_name: "workspace::NewThreadGrok",
            },
            CommandEntry {
                label_key: "cmd.next_tab",
                action_name: "workspace::SelectNextTab",
            },
            CommandEntry {
                label_key: "cmd.prev_tab",
                action_name: "workspace::SelectPrevTab",
            },
            CommandEntry {
                label_key: "cmd.next_thread",
                action_name: "workspace::SelectNextThread",
            },
            CommandEntry {
                label_key: "cmd.prev_thread",
                action_name: "workspace::SelectPrevThread",
            },
            CommandEntry {
                label_key: "cmd.thread_history",
                action_name: "workspace::ThreadHistory",
            },
            CommandEntry {
                label_key: "cmd.continue_in_new_session",
                action_name: "workspace::ContinueInNewSession",
            },
            CommandEntry {
                label_key: "cmd.report_bug",
                action_name: "workspace::ReportBug",
            },
            CommandEntry {
                label_key: "cmd.open_logs",
                action_name: "workspace::OpenLogs",
            },
            CommandEntry {
                label_key: "cmd.about",
                action_name: "workspace::About",
            },
            CommandEntry {
                label_key: "cmd.open_settings",
                action_name: "workspace::OpenSettings",
            },
            CommandEntry {
                label_key: "cmd.open_settings_json",
                action_name: "workspace::OpenSettingsJson",
            },
            CommandEntry {
                label_key: "cmd.open_recent",
                action_name: "workspace::OpenRecent",
            },
            CommandEntry {
                label_key: "cmd.open_dialog",
                action_name: "workspace::OpenDialog",
            },
            CommandEntry {
                label_key: "cmd.shortcut_sheet",
                action_name: "workspace::ShortcutSheet",
            },
            CommandEntry {
                label_key: "cmd.usage_limits",
                action_name: "workspace::ShowUsageLimits",
            },
            CommandEntry {
                label_key: "cmd.usage_stats",
                action_name: "workspace::UsageStats",
            },
            CommandEntry {
                label_key: "cmd.copy_path_line",
                action_name: "workspace::CopyPathWithLine",
            },
            CommandEntry {
                label_key: "cmd.quote_selection",
                action_name: "workspace::QuoteSelectionInThread",
            },
            CommandEntry {
                label_key: "cmd.close_all_tabs",
                action_name: "workspace::CloseAllTabs",
            },
            CommandEntry {
                label_key: "cmd.toggle_pin_tab",
                action_name: "workspace::TogglePinTab",
            },
            CommandEntry {
                label_key: "cmd.open_in_vscode",
                action_name: "workspace::OpenInVsCode",
            },
            CommandEntry {
                label_key: "cmd.open_in_cursor",
                action_name: "workspace::OpenInCursor",
            },
            CommandEntry {
                label_key: "cmd.open_in_zed",
                action_name: "workspace::OpenInZed",
            },
            CommandEntry {
                label_key: "cmd.open_in_terminal",
                action_name: "workspace::OpenInTerminal",
            },
            CommandEntry {
                label_key: "cmd.show_ports",
                action_name: "workspace::ShowPorts",
            },
            CommandEntry {
                label_key: "cmd.show_inbox",
                action_name: "workspace::ShowInbox",
            },
            CommandEntry {
                label_key: "cmd.show_resources",
                action_name: "workspace::ShowResources",
            },
            CommandEntry {
                label_key: "cmd.show_cleanup",
                action_name: "workspace::ShowCleanup",
            },
            CommandEntry {
                label_key: "cmd.cleanup_task",
                action_name: "workspace::CleanupTask",
            },
            CommandEntry {
                label_key: "cmd.undo_file_operation",
                action_name: "workspace::UndoFileOperation",
            },
            CommandEntry {
                label_key: "cmd.review_pulls_requested",
                action_name: "workspace::ReviewPullsRequested",
            },
            CommandEntry {
                label_key: "cmd.review_pulls_assigned",
                action_name: "workspace::ReviewPullsAssigned",
            },
            CommandEntry {
                label_key: "cmd.review_pulls_authored",
                action_name: "workspace::ReviewPullsAuthored",
            },
        ]
    }

    pub(crate) fn get(&self, index: usize) -> Option<CommandEntry> {
        self.entries().get(index).copied()
    }
}

pub(crate) static COMMAND_REGISTRY: CommandRegistry = CommandRegistry;

/// Display names (i18n keys) for bound actions not in `COMMAND_REGISTRY`: editor/agent/others.
/// **Every bound action in the default keymap must have a label in the registry or here**
/// (enforced by `every_bound_action_has_a_label` in `shortcut_sheet.rs`).
pub(crate) const ACTION_LABELS: &[(&str, &str)] = &[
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
    ("editor::Fold", "key.fold"),
    ("editor::Unfold", "key.unfold"),
    ("editor::ToggleFold", "key.toggle_fold"),
    ("editor::UnfoldAll", "key.unfold_all"),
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
    ("editor::SelectColumnUp", "key.select_column_up"),
    ("editor::SelectColumnDown", "key.select_column_down"),
    ("editor::SelectColumnLeft", "key.select_column_left"),
    ("editor::SelectColumnRight", "key.select_column_right"),
    ("editor::MatchBracket", "key.match_bracket"),
    ("editor::Cancel", "key.cancel"),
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
    // ── Search tab ──
    ("search_ui::OpenMatchToSide", "key.open_match_to_side"),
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
    // ── Other (workspace / mycoder entries not in the registry) ──
    ("workspace::CommandPalette", "key.command_palette"),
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
pub(crate) fn label_for_action(action: &str) -> SharedString {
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
pub(crate) fn section_label(context: &str) -> SharedString {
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

/// The effective keymap rows for display surfaces that do not have the shortcut sheet's editing
/// state: the platform defaults with the user's keymap.json on disk laid over them (the same
/// merge the sheet uses while it is open).
pub(crate) fn effective_binding_rows(cx: &App) -> Vec<ActionBinding> {
    super::keymap_editing::KeymapEditing::load(settings::user_keymap_path(cx)).rows
}

/// Key to advertise for `action`: a binding that works everywhere first (the palette opens
/// anywhere), then the first contextual one. Mirrors `keymap_core::key_for_action`.
pub(crate) fn display_key_for_action(rows: &[ActionBinding], action: &str) -> Option<String> {
    let mut contextual = None;
    for row in rows.iter().filter(|row| row.action == action) {
        let Some(key) = row.keys.first() else {
            continue;
        };
        if row.context.trim().is_empty() {
            return Some(key.clone());
        }
        contextual.get_or_insert_with(|| key.clone());
    }
    contextual
}

#[cfg(test)]
mod command_registry_tests {
    use super::*;

    #[test]
    pub(crate) fn action_names_are_unique() {
        let entries = COMMAND_REGISTRY.entries();
        for (index, entry) in entries.iter().enumerate() {
            assert!(entries[..index]
                .iter()
                .all(|other| other.action_name != entry.action_name));
        }
    }

    /// Every palette row points to a registered action and a translated label (so a typo in a
    /// name cannot create a row that does nothing when pressed).
    #[gpui::test]
    fn every_palette_command_resolves(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for entry in CommandRegistry.entries() {
                assert!(
                    cx.build_action(entry.action_name, None).is_ok(),
                    "unregistered action: {}",
                    entry.action_name
                );
                assert_ne!(
                    i18n::translate(entry.label_key),
                    entry.label_key,
                    "label with no translation: {}",
                    entry.label_key
                );
            }
        });
    }

    /// The destinations of the per-agent new-thread actions (B28) cover every agent in the
    /// catalog, one by one.
    #[test]
    fn agent_thread_actions_cover_the_catalog() {
        let mut labels = crate::workspace::editor_area::AGENT_THREAD_LABELS.to_vec();
        labels.sort_unstable();
        let mut catalog = acp_client::AGENT_LABELS.to_vec();
        catalog.sort_unstable();
        assert_eq!(labels, catalog);
        // Agents derived from palette rows use the same order (hiding rows for unused agents, O16).
        let from_palette: Vec<&str> = COMMAND_REGISTRY
            .entries()
            .iter()
            .filter_map(|entry| {
                crate::workspace::editor_area::agent_for_thread_action(entry.action_name)
            })
            .collect();
        assert_eq!(
            from_palette,
            crate::workspace::editor_area::AGENT_THREAD_LABELS.to_vec()
        );
    }

    /// Fleet and explorer commands that used to be key-only are palette rows too.
    #[test]
    fn fleet_and_explorer_actions_are_in_the_palette() {
        for action in [
            "workspace::NewTask",
            "workspace::StageOne",
            "workspace::StageTwo",
            "workspace::StageThree",
            "workspace::ToggleLineage",
            "workspace::ControlNext",
            "workspace::CleanupTask",
            "workspace::UndoFileOperation",
        ] {
            assert!(
                COMMAND_REGISTRY
                    .entries()
                    .iter()
                    .any(|entry| entry.action_name == action),
                "{action} is missing from the palette"
            );
        }
    }

    /// O16: do not show "New thread (...)" for unused agents in the palette, and do not open it
    /// even when invoked from a key left in keymap.json (only show a notification).
    #[gpui::test]
    fn disabled_agents_leave_the_palette(cx: &mut gpui::TestAppContext) {
        use crate::workspace::*;
        let root =
            std::env::temp_dir().join(format!("mycoder_disabled_agents_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"agent_prewarm":false,"enabled_agents":["codex"]}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_command_palette(&CommandPalette, window, cx);
            let shown = workspace
                .overlays
                .picker
                .as_ref()
                .expect("palette")
                .read(cx)
                .matched_ids();
            let index_of = |action: &str| {
                COMMAND_REGISTRY
                    .entries()
                    .iter()
                    .position(|entry| entry.action_name == action)
                    .expect("registered")
            };
            assert!(!shown.contains(&index_of("workspace::NewThreadKimi")));
            assert!(shown.contains(&index_of("workspace::NewThreadCodex")));
            // Fleet commands are listed too, not only reachable by their keys.
            assert!(shown.contains(&index_of("workspace::NewTask")));

            let before = workspace
                .active_session_mut()
                .agent_panel
                .read(cx)
                .active_thread();
            workspace.new_agent_thread_with("Kimi CLI", cx);
            assert_eq!(
                workspace
                    .active_session_mut()
                    .agent_panel
                    .read(cx)
                    .active_thread(),
                before,
                "does not open"
            );
            assert!(
                workspace
                    .notifications
                    .toasts
                    .iter()
                    .any(|toast| toast.text.contains("Kimi CLI")),
                "shows a notification"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
