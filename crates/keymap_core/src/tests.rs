//! Unit tests for the keymap: the Linux default map and the JSON-to-bindings conversion.

#[cfg(test)]
mod linux_keymap_tests {
    use crate::*;

    fn linux_sections() -> Vec<KeymapSection> {
        parse(&default_keymap_json()).expect("default keymap parses")
    }

    /// Every keystroke is written the way gpui canonicalizes it (modifier order
    /// cmd → ctrl → alt → shift, no duplicated modifier), and no mac-only notation remains.
    #[test]
    fn default_keys_are_canonical() {
        for section in linux_sections() {
            for keystroke in section.bindings.keys() {
                assert_eq!(
                    crate::user_keymap::canonical(keystroke),
                    *keystroke,
                    "in context `{}`: `{keystroke}` is not written canonically",
                    section.context
                );
            }
        }
        assert!(
            !DEFAULT_KEYMAP_JSON.contains("\"cmd-"),
            "`cmd-` is the mac/Super spelling; the Linux map uses ctrl/alt"
        );
    }

    /// The Agent panel carries the opencode-style keys: ⌃⇧T cycles the model **variant**, ⌃T is
    /// NewThread, ⌃X M opens the model menu, Shift+Tab cycles the agent.
    #[test]
    fn agent_panel_binds_the_opencode_style_keys() {
        let sections = linux_sections();
        for context in ["AgentPanel", "AgentPanel > Editor"] {
            let section = sections
                .iter()
                .find(|section| section.context == context)
                .unwrap_or_else(|| panic!("missing section `{context}`"));
            for (key, action) in [
                ("ctrl-shift-t", "agent::CycleVariant"),
                ("ctrl-t", "workspace::NewThread"),
                ("ctrl-alt-shift-tab", "agent::CycleAgentBackward"),
                ("ctrl-alt-shift-t", "agent::CycleVariantBackward"),
                ("ctrl-x a", "agent::AgentSelector"),
                ("ctrl-x m", "agent::ModelSelector"),
                ("ctrl-x t", "agent::VariantSelector"),
                ("ctrl-x p", "agent::CycleMode"),
                ("ctrl-x r", "agent::ResumeSession"),
                ("shift-tab", "agent::CycleAgent"),
            ] {
                assert_eq!(
                    section.bindings.get(key).map(String::as_str),
                    Some(action),
                    "`{context}`: `{key}`"
                );
            }
        }
    }

    /// Scroll keys live in the surface contexts (AgentPanel / FleetControl / Explorer / Herd /
    /// Settings) and **must not go in the global no-context section** (gpui resolves no-context
    /// bindings at the same depth as the deepest context, so global ones would hijack the editor's
    /// home / end and PageUp). In the terminal, Shift+PageUp/PageDown move the scrollback, while
    /// plain PageUp/PageDown have no binding and reach the shell / TUI unchanged.
    #[test]
    fn scroll_keys_are_per_context_and_terminal_scrollback_is_shifted() {
        let sections = linux_sections();
        for context in ["AgentPanel", "FleetControl", "Explorer", "Herd", "Settings"] {
            let bindings = &sections
                .iter()
                .find(|section| section.context == context)
                .unwrap_or_else(|| panic!("{context} section"))
                .bindings;
            for (key, action) in [
                ("pageup", "ui::ScrollPageUp"),
                ("pagedown", "ui::ScrollPageDown"),
                ("ctrl-up", "ui::ScrollLineUp"),
                ("ctrl-down", "ui::ScrollLineDown"),
                ("home", "ui::ScrollToTop"),
                ("end", "ui::ScrollToBottom"),
            ] {
                assert_eq!(
                    bindings.get(key).map(String::as_str),
                    Some(action),
                    "`{key}` in {context}"
                );
            }
        }

        // The editor (a deeper context) has home / end, so in a composer or input row those win
        // (scrolling only works when the surface itself has focus).
        let editor = &sections[0].bindings;
        assert_eq!(
            editor.get("home").map(String::as_str),
            Some("editor::MoveToLineStart")
        );

        // Editor scrolling (2026-11-25): PageUp/PageDown and ⌃↑/⌃↓ move the viewport, while
        // ⌃Home/⌃End mean document start/end (the VSCode convention) and scrolling all the way is
        // shifted to ctrl-alt.
        for (key, action) in [
            ("pageup", "ui::ScrollPageUp"),
            ("pagedown", "ui::ScrollPageDown"),
            ("ctrl-up", "ui::ScrollLineUp"),
            ("ctrl-down", "ui::ScrollLineDown"),
            ("ctrl-home", "editor::MoveToStart"),
            ("ctrl-end", "editor::MoveToEnd"),
            ("ctrl-alt-home", "ui::ScrollToTop"),
            ("ctrl-alt-end", "ui::ScrollToBottom"),
        ] {
            assert_eq!(
                editor.get(key).map(String::as_str),
                Some(action),
                "`{key}` in Editor"
            );
        }

        let terminal = sections
            .iter()
            .find(|section| section.context == TERMINAL_CONTEXT)
            .expect("terminal section");
        assert_eq!(
            terminal.bindings.get("shift-pageup").map(String::as_str),
            Some("terminal::ScrollPageUp")
        );
        assert_eq!(
            terminal.bindings.get("shift-pagedown").map(String::as_str),
            Some("terminal::ScrollPageDown")
        );
        // Don't bind plain PageUp / PageDown in the terminal (they are sent to the shell via
        // key_down).
        assert!(!terminal.bindings.contains_key("pageup"));
        assert!(!terminal.bindings.contains_key("pagedown"));

        // Don't put scrolling in the global (no-context) section (to avoid the "deepest context
        // resolution" problem above recurring).
        let global = sections
            .iter()
            .find(|section| section.context.is_empty())
            .expect("global section");
        for key in ["pageup", "pagedown", "ctrl-up", "ctrl-down", "home", "end"] {
            assert!(
                !global.bindings.contains_key(key),
                "don't put `{key}` in the global section"
            );
        }
    }

    /// Selection/deletion to line and document start/end, and backward word deletion, use VSCode
    /// spellings.
    #[test]
    fn edge_selection_and_deletion_keys_follow_vscode() {
        let sections = linux_sections();
        let editor = &sections[0].bindings;
        for (key, action) in [
            ("shift-home", "editor::SelectToLineStart"),
            ("ctrl-shift-home", "editor::SelectToStart"),
            ("ctrl-shift-end", "editor::SelectToEnd"),
            ("ctrl-delete", "editor::DeleteWordForward"),
            ("ctrl-shift-backspace", "editor::DeleteToLineStart"),
            ("ctrl-shift-delete", "editor::DeleteToLineEnd"),
            ("ctrl-shift-left", "editor::SelectWordLeft"),
            ("ctrl-backspace", "editor::DeleteWordBackward"),
            // ctrl-d stays SelectNext (multiple cursors), not emacs delete.
            ("ctrl-d", "editor::SelectNext"),
        ] {
            assert_eq!(
                editor.get(key).map(String::as_str),
                Some(action),
                "`{key}` in Editor"
            );
        }
        // emacs-style movement keys are not carried over (they collide with standard ctrl keys)
        for key in ["ctrl-n", "ctrl-p", "ctrl-f", "ctrl-b", "ctrl-h", "ctrl-k"] {
            assert!(!editor.contains_key(key), "`{key}` should not be in Editor");
        }
    }

    /// Inside the terminal, app actions use Ctrl+Shift+letter, while ⌃ + letter reaches the shell /
    /// TUI (not swallowed by global ⌃F, ⌃W, ⌃P, ⌃J, etc.).
    #[test]
    fn terminal_keys_use_ctrl_shift_and_leave_control_keys_to_the_shell() {
        let sections = linux_sections();
        let terminal = sections
            .iter()
            .find(|section| section.context == TERMINAL_CONTEXT)
            .expect("terminal section");
        for (key, action) in [
            ("ctrl-shift-c", "terminal::Copy"),
            ("ctrl-shift-v", "terminal::Paste"),
            ("ctrl-shift-a", "terminal::SelectAll"),
            ("ctrl-shift-f", "terminal::Find"),
            ("ctrl-shift-k", "terminal::Clear"),
            ("ctrl-shift-t", "terminal::NewTab"),
            ("ctrl-shift-w", "terminal::CloseTab"),
            ("ctrl-shift-\\", "terminal::Split"),
            ("ctrl-alt-shift-\\", "terminal::SplitDown"),
            // Windows Terminal / VSCode zoom keys
            ("ctrl-=", "terminal::ZoomIn"),
            ("ctrl-+", "terminal::ZoomIn"),
            ("ctrl--", "terminal::ZoomOut"),
            ("ctrl-0", "terminal::ZoomReset"),
        ] {
            assert_eq!(
                terminal.bindings.get(key).map(String::as_str),
                Some(action),
                "`{key}`"
            );
        }
        // Even when a global ⌃ + letter binding exists, NoAction removes it inside the terminal so
        // the key reaches the shell.
        for key in [
            "ctrl-f",
            "ctrl-w",
            "ctrl-p",
            "ctrl-j",
            "ctrl-n",
            "ctrl-o",
            "ctrl-h",
            "ctrl-i",
            "ctrl-\\",
            "ctrl-k ctrl-c",
            "ctrl-k ctrl-s",
            "ctrl-k ctrl-t",
            "ctrl-k ctrl-w",
            "ctrl-k shift-enter",
        ] {
            assert_eq!(
                terminal.bindings.get(key).map(String::as_str),
                Some(NO_ACTION),
                "`{key}` doesn't reach the terminal"
            );
        }
        // ⌃C / ⌃V belong to the shell (SIGINT / insert character). Don't use them for terminal
        // actions.
        assert!(!terminal.bindings.contains_key("ctrl-c"));
        assert!(!terminal.bindings.contains_key("ctrl-v"));
        // Shift-modified keys such as ⌃⇧P (command palette) still work globally.
        assert!(!terminal.bindings.contains_key("ctrl-shift-p"));
        // The terminal section comes after the global one (gpui takes the later binding at equal
        // depth).
        let terminal_index = sections
            .iter()
            .position(|section| section.context == TERMINAL_CONTEXT);
        let global_index = sections
            .iter()
            .position(|section| section.context.is_empty());
        assert!(terminal_index > global_index);
        // The NoAction masks are added at load time, not hand-written into the source map.
        assert!(!DEFAULT_KEYMAP_JSON.contains(NO_ACTION));
    }

    /// No macOS-only concept is bound in the Linux map.
    #[test]
    fn macos_only_concepts_are_not_bound() {
        let json = default_keymap_json();
        assert!(
            !json.contains("workspace::Hide\""),
            "Hide is a macOS-only concept"
        );
        assert!(
            !json.contains("workspace::HideOthers"),
            "HideOthers is a macOS-only concept"
        );
    }

    #[test]
    fn keystrokes_are_spelled_out() {
        assert_eq!(keystroke_label("ctrl-shift-p"), "Ctrl+Shift+P");
        assert_eq!(keystroke_label("ctrl-s"), "Ctrl+S");
        assert_eq!(keystroke_label("alt-f4"), "Alt+F4");
        assert_eq!(keystroke_label("f2"), "F2");
        assert_eq!(keystroke_label("ctrl-k ctrl-i"), "Ctrl+K Ctrl+I");
        // `cmd` is Super on Linux, not a mac symbol and not the Windows key.
        assert_eq!(keystroke_label("cmd-p"), "Super+P");
    }

    /// Labels inserted into locale `%{key}` placeholders must match the key actually pressed.
    #[test]
    fn locale_shortcut_labels() {
        let cases = [
            ("ctrl-w", "Ctrl+W"),
            ("ctrl-shift-enter", "Ctrl+Shift+Enter"),
            ("enter", "Enter"),
            ("shift-enter", "Shift+Enter"),
            ("ctrl-enter", "Ctrl+Enter"),
            ("ctrl-k shift-enter", "Ctrl+K Shift+Enter"),
            ("ctrl-\\", "Ctrl+\\"),
            ("ctrl-shift-g", "Ctrl+Shift+G"),
            ("ctrl-alt-g", "Ctrl+Alt+G"),
            ("alt-z", "Alt+Z"),
            ("backspace", "Backspace"),
            ("ctrl-0", "Ctrl+0"),
        ];
        for (keystroke, label) in cases {
            assert_eq!(keystroke_label(keystroke), label, "`{keystroke}`");
        }
    }
}

mod default_keymap_tests {
    use crate::*;

    #[test]
    fn reverse_lookup() {
        let sections = parse(DEFAULT_KEYMAP_JSON).expect("default keymap parses");
        // Reverse lookup (command palette key hints, M13).
        let key = key_for_action(&sections, "workspace::FileFinder").expect("ctrl-p exists");
        assert_eq!(key, "ctrl-p");
        assert!(key_for_action(&sections, "workspace::nonexistent").is_none());
        // Prefer keys that work everywhere (ctrl-t only inside an Agent tab, ⏎ only inside a Fleet
        // list).
        assert_eq!(
            key_for_action(&sections, "workspace::NewThread").as_deref(),
            Some("ctrl-shift-a")
        );
        assert_eq!(
            key_for_action(&sections, "workspace::ControlNext").as_deref(),
            Some("ctrl-shift-u")
        );
        // If it only exists with a context, return that one.
        assert_eq!(
            key_for_action(&sections, "workspace::WorkspaceSymbols").as_deref(),
            Some("ctrl-t")
        );
    }

    #[test]
    fn parses_sections_and_bindings() {
        let sections = parse(DEFAULT_KEYMAP_JSON).expect("default keymap parses");
        assert_eq!(sections.len(), 10);
        assert_eq!(sections[0].context, "Editor");
        // Ctrl+S is on the workspace side because of the format-on-save hook (M11).
        assert_eq!(
            sections[0].bindings.get("ctrl-s").map(String::as_str),
            Some("workspace::SaveActive")
        );
        // The second section is AgentPanel (Ctrl+W closes the active thread; when the transcript
        // has focus, Ctrl+A / Ctrl+C select and copy output).
        assert_eq!(sections[1].context, "AgentPanel");
        assert_eq!(
            sections[1].bindings.get("ctrl-w").map(String::as_str),
            Some("agent::CloseActiveThread")
        );
        assert_eq!(
            sections[1].bindings.get("ctrl-a").map(String::as_str),
            Some("editor::SelectAll")
        );
        assert_eq!(
            sections[1].bindings.get("ctrl-c").map(String::as_str),
            Some("editor::Copy")
        );
        // Ctrl+T = new thread (the counterpart of Ctrl+W closing; same as the terminal's Ctrl+T /
        // Ctrl+W). The input field is an Editor, so put it after the editor's Ctrl+T (symbol
        // search) in the third section, "AgentPanel > Editor", so it wins.
        assert_eq!(
            sections[1].bindings.get("ctrl-t").map(String::as_str),
            Some("workspace::NewThread")
        );
        assert_eq!(sections[2].context, "AgentPanel > Editor");
        assert_eq!(
            sections[2].bindings.get("ctrl-t").map(String::as_str),
            Some("workspace::NewThread")
        );
        // The fourth section is the control surface (⏎ = go to the head of the attention queue,
        // P3)
        assert_eq!(sections[3].context, "FleetControl");
        assert_eq!(
            sections[3].bindings.get("enter").map(String::as_str),
            Some("workspace::ControlNext")
        );
        // The fifth section is the Explorer (Ctrl+Z = undo file operation, H30; separate from the
        // editor's Ctrl+Z)
        assert_eq!(sections[4].context, "Explorer");
        assert_eq!(
            sections[4].bindings.get("ctrl-z").map(String::as_str),
            Some("workspace::UndoFileOperation")
        );
        // Sections 6–7 are scrolling surfaces (Herd, Settings); section 8 is global (empty context).
        assert_eq!(sections[5].context, "Herd");
        assert_eq!(
            sections[5].bindings.get("pageup").map(String::as_str),
            Some("ui::ScrollPageUp")
        );
        // Editor (first section) scrolling (2026-11-25): PageUp/PageDown and ⌃↑/⌃↓ move the
        // viewport; ⌃Home/⌃End go to the document start/end, and scrolling all the way is
        // ctrl-alt-home/end. These dispatch the same ui::Scroll* as other surfaces, so in a plain
        // composer (with no handler) they bubble to the parent surface (e.g. transcript).
        for (key, action) in [
            ("pageup", "ui::ScrollPageUp"),
            ("pagedown", "ui::ScrollPageDown"),
            ("ctrl-up", "ui::ScrollLineUp"),
            ("ctrl-down", "ui::ScrollLineDown"),
            ("ctrl-home", "editor::MoveToStart"),
            ("ctrl-end", "editor::MoveToEnd"),
            ("ctrl-alt-home", "ui::ScrollToTop"),
            ("ctrl-alt-end", "ui::ScrollToBottom"),
        ] {
            assert_eq!(
                sections[0].bindings.get(key).map(String::as_str),
                Some(action),
                "`{key}` in Editor"
            );
        }
        assert_eq!(sections[6].context, "Settings");
        assert_eq!(
            sections[6].bindings.get("end").map(String::as_str),
            Some("ui::ScrollToBottom")
        );
        assert!(sections[7].context.is_empty());
        assert_eq!(
            sections[7].bindings.get("alt-f4").map(String::as_str),
            Some("mycoder::Quit")
        );
        // The terminal comes last (if placed before the global section, Ctrl+F etc. would lose to
        // the global bindings)
        assert_eq!(sections[8].context, TERMINAL_CONTEXT);
        assert_eq!(
            sections[8].bindings.get("ctrl-shift-f").map(String::as_str),
            Some("terminal::Find")
        );
    }

    #[test]
    fn missing_fields_default_gracefully() {
        // No crash even if context or bindings are omitted
        let sections = parse(r#"[{ "bindings": { "esc": "app::Escape" } }, {}]"#).unwrap();
        assert_eq!(sections.len(), 2);
        assert!(sections[0].context.is_empty());
        assert!(sections[1].bindings.is_empty());
    }

    #[test]
    fn invalid_json_errors() {
        assert!(parse("not json").is_err());
    }
}
