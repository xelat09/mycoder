//! keymap_core — convert a JSON keymap with context predicates into gpui [`KeyBinding`]s.
//!
//! Format (mycoder's JSON keymap with contexts and action names):
//! ```json
//! [
//!   { "context": "Editor", "bindings": { "ctrl-s": "editor::Save", "enter": "editor::Newline" } }
//! ]
//! ```
//! Actions are referenced by name (`namespace::Name`) and resolved at runtime with
//! [`App::build_action`] (so this crate does not depend on concrete action types). Unregistered
//! actions, invalid predicates, and invalid keys are **skipped individually** with a warning, while
//! the rest are kept (partial load).

use anyhow::{Context as _, Result};
use gpui::{App, KeyBinding, KeyBindingContextPredicate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::rc::Rc;

pub mod os_shortcuts;
pub mod user_keymap;

/// One keymap section (bindings for a single context predicate).
///
/// `Serialize` is needed to add the terminal passthrough entries and write the map back out.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KeymapSection {
    /// Context predicate (e.g. `"Editor"`, `"Workspace && !menu"`). Empty means everywhere.
    #[serde(default)]
    pub context: String,
    /// Keystroke → action name.
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
}

/// Parse JSON into a list of sections (structure validation only; does not resolve actions).
pub fn parse(json: &str) -> Result<Vec<KeymapSection>> {
    serde_json::from_str(json).context("failed to parse keymap JSON")
}

/// Convert a JSON keymap into [`KeyBinding`]s. Broken entries are skipped with a warning (partial
/// load).
pub fn load_bindings(json: &str, cx: &App) -> Result<Vec<KeyBinding>> {
    let sections = parse(json)?;
    let mut bindings = Vec::new();

    for section in sections {
        let predicate: Option<Rc<KeyBindingContextPredicate>> = if section.context.trim().is_empty()
        {
            None
        } else {
            match KeyBindingContextPredicate::parse(&section.context) {
                Ok(predicate) => Some(Rc::new(predicate)),
                Err(error) => {
                    eprintln!(
                        "keymap: invalid predicate for context `{}`: {error}",
                        section.context
                    );
                    continue;
                }
            }
        };

        for (keystrokes, action_name) in &section.bindings {
            let action = match cx.build_action(action_name, None) {
                Ok(action) => action,
                Err(error) => {
                    eprintln!("keymap: cannot resolve action `{action_name}`: {error}");
                    continue;
                }
            };
            match KeyBinding::load(keystrokes, action, predicate.clone(), false, None, cx) {
                Ok(binding) => bindings.push(binding),
                Err(error) => eprintln!("keymap: invalid key `{keystrokes}`: {error}"),
            }
        }
    }
    Ok(bindings)
}

/// Reverse-lookup a keystroke label from an action name (command palette key hints, M13).
/// Search **bindings that work everywhere (no context) first**, then fall back to one contextual
/// binding in section order. The palette can be opened anywhere, so showing Ctrl+T (new thread) that
/// only works inside an Agent tab, or ⏎ that only works inside a Fleet list, would advertise a key
/// that doesn't work at the current location (2026-11-02).
pub fn key_for_action(sections: &[KeymapSection], action: &str) -> Option<String> {
    let global = sections
        .iter()
        .filter(|section| section.context.trim().is_empty());
    let contextual = sections
        .iter()
        .filter(|section| !section.context.trim().is_empty());
    global
        .chain(contextual)
        .flat_map(|section| section.bindings.iter())
        .find(|(_, bound_action)| bound_action.as_str() == action)
        .map(|(keystrokes, _)| keystrokes.clone())
}

/// Turn a keystroke into the label shown in the UI (`ctrl-shift-p` → `Ctrl+Shift+P`).
///
/// The UI passes the same notation the keymap uses, so a hint can never advertise a key that is not
/// actually bound (the welcome screen once hardcoded `⌘O` and showed mac symbols on Linux,
/// 2026-08-22).
pub fn keystroke_label(keystroke: &str) -> String {
    linux_keystroke(keystroke)
}

/// Linux conventional notation (`ctrl-shift-p` → `Ctrl+Shift+P`).
///
/// `cmd` is the Super key on Linux, so it is spelled out rather than drawn as a mac symbol.
fn linux_keystroke(keystrokes: &str) -> String {
    keystrokes
        .split_whitespace()
        .map(|chord| {
            let mut parts: Vec<String> = Vec::new();
            let mut key = "";
            for part in chord.split('-') {
                match part {
                    "cmd" => parts.push("Super".to_string()),
                    "ctrl" => parts.push("Ctrl".to_string()),
                    "alt" => parts.push("Alt".to_string()),
                    "shift" => parts.push("Shift".to_string()),
                    "fn" => parts.push("Fn".to_string()),
                    other => key = other,
                }
            }
            let key = match key {
                "enter" => "Enter".to_string(),
                "escape" => "Esc".to_string(),
                "space" => "Space".to_string(),
                "backspace" => "Backspace".to_string(),
                "delete" => "Delete".to_string(),
                "tab" => "Tab".to_string(),
                "left" => "Left".to_string(),
                "right" => "Right".to_string(),
                "up" => "Up".to_string(),
                "down" => "Down".to_string(),
                "home" => "Home".to_string(),
                "end" => "End".to_string(),
                other if other.len() == 1 => other.to_uppercase(),
                other => {
                    if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) {
                        other.to_uppercase()
                    } else {
                        other.to_string()
                    }
                }
            };
            parts.push(key);
            parts.join("+")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Built-in default keymap (Linux conventions, following VSCode). Editing actions are in the
/// `editor` namespace, quitting is `mycoder`.
///
/// This is the **only** keymap: there is no second, derived map for another platform. Every
/// keystroke is written the way gpui canonicalizes it (modifier order cmd → ctrl → alt → shift),
/// and a unit test guards that.
///
/// **The `Terminal` section must come last** (after the global section). gpui treats bindings with
/// no context as having "the same depth as the deepest context", and at equal depth **the binding
/// added later wins**. When the terminal has focus it is the deepest context, so its Ctrl+F loses
/// to the global Ctrl+F (buffer search) unless it is placed after it (it really did lose until
/// 2026-09-26).
pub const DEFAULT_KEYMAP_JSON: &str = r#"[
  {
    "context": "Editor",
    "bindings": {
      "alt-down": "editor::MoveLineDown",
      "alt-shift-f": "workspace::Format",
      "alt-up": "editor::MoveLineUp",
      "alt-z": "editor::ToggleSoftWrap",
      "backspace": "editor::Backspace",
      "ctrl-/": "editor::ToggleComment",
      "ctrl-[": "editor::Outdent",
      "ctrl-]": "editor::Indent",
      "ctrl-a": "editor::SelectAll",
      "ctrl-alt-down": "editor::AddCursorBelow",
      "ctrl-alt-end": "ui::ScrollToBottom",
      "ctrl-alt-home": "ui::ScrollToTop",
      "ctrl-alt-k": "workspace::QuoteSelectionInThread",
      "ctrl-alt-up": "editor::AddCursorAbove",
      "ctrl-backspace": "editor::DeleteWordBackward",
      "ctrl-c": "editor::Copy",
      "ctrl-d": "editor::SelectNext",
      "ctrl-delete": "editor::DeleteWordForward",
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-end": "editor::MoveToEnd",
      "ctrl-enter": "agent::SubmitPrompt",
      "ctrl-g": "workspace::GoToLine",
      "ctrl-home": "editor::MoveToStart",
      "ctrl-k ctrl-0": "editor::UnfoldAll",
      "ctrl-k ctrl-i": "workspace::ShowHover",
      "ctrl-k ctrl-l": "editor::ToggleFold",
      "ctrl-k v": "editor::ToggleSidePreview",
      "ctrl-left": "editor::MoveWordLeft",
      "ctrl-right": "editor::MoveWordRight",
      "ctrl-s": "workspace::SaveActive",
      "ctrl-shift-[": "editor::Fold",
      "ctrl-shift-]": "editor::Unfold",
      "ctrl-shift-backspace": "editor::DeleteToLineStart",
      "ctrl-shift-delete": "editor::DeleteToLineEnd",
      "ctrl-shift-end": "editor::SelectToEnd",
      "ctrl-shift-home": "editor::SelectToStart",
      "ctrl-shift-k": "editor::DeleteLine",
      "ctrl-shift-left": "editor::SelectWordLeft",
      "ctrl-shift-o": "workspace::OutlineSymbols",
      "ctrl-shift-right": "editor::SelectWordRight",
      "ctrl-shift-v": "editor::ToggleRenderedMarkdown",
      "ctrl-shift-z": "editor::Redo",
      "ctrl-shift-{": "editor::Fold",
      "ctrl-shift-}": "editor::Unfold",
      "ctrl-space": "workspace::TriggerCompletion",
      "ctrl-t": "workspace::WorkspaceSymbols",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-v": "editor::Paste",
      "ctrl-x": "editor::Cut",
      "ctrl-y": "editor::Redo",
      "ctrl-z": "editor::Undo",
      "delete": "editor::Delete",
      "down": "editor::MoveDown",
      "end": "editor::MoveToLineEnd",
      "enter": "editor::Newline",
      "escape": "editor::Cancel",
      "f12": "workspace::GoToDefinition",
      "f2": "workspace::Rename",
      "f3": "workspace::NextSearchMatch",
      "f7": "workspace::NextHunk",
      "f8": "workspace::NextDiagnostic",
      "home": "editor::MoveToLineStart",
      "left": "editor::MoveLeft",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp",
      "right": "editor::MoveRight",
      "alt-shift-down": "editor::DuplicateLineDown",
      "alt-shift-up": "editor::DuplicateLineUp",
      "shift-down": "editor::SelectDown",
      "shift-end": "editor::SelectToLineEnd",
      "shift-enter": "editor::InsertNewline",
      "shift-f12": "workspace::FindReferences",
      "shift-f3": "workspace::PrevSearchMatch",
      "shift-f7": "workspace::PrevHunk",
      "shift-f8": "workspace::PrevDiagnostic",
      "shift-home": "editor::SelectToLineStart",
      "shift-left": "editor::SelectLeft",
      "shift-right": "editor::SelectRight",
      "shift-tab": "editor::Outdent",
      "shift-up": "editor::SelectUp",
      "tab": "editor::TabIndent",
      "up": "editor::MoveUp"
    }
  },
  {
    "context": "AgentPanel",
    "bindings": {
      "ctrl-a": "editor::SelectAll",
      "ctrl-alt-shift-t": "agent::CycleVariantBackward",
      "ctrl-alt-shift-tab": "agent::CycleAgentBackward",
      "ctrl-c": "editor::Copy",
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-f": "agent::FindInTranscript",
      "ctrl-shift-t": "agent::CycleVariant",
      "ctrl-t": "workspace::NewThread",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-w": "agent::CloseActiveThread",
      "ctrl-x a": "agent::AgentSelector",
      "ctrl-x f": "agent::FindInTranscript",
      "ctrl-x m": "agent::ModelSelector",
      "ctrl-x n": "workspace::NewThread",
      "ctrl-x p": "agent::CycleMode",
      "ctrl-x r": "agent::ResumeSession",
      "ctrl-x t": "agent::VariantSelector",
      "end": "ui::ScrollToBottom",
      "home": "ui::ScrollToTop",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp",
      "shift-tab": "agent::CycleAgent"
    }
  },
  {
    "context": "AgentPanel > Editor",
    "bindings": {
      "ctrl-alt-shift-t": "agent::CycleVariantBackward",
      "ctrl-alt-shift-tab": "agent::CycleAgentBackward",
      "ctrl-shift-t": "agent::CycleVariant",
      "ctrl-t": "workspace::NewThread",
      "ctrl-x a": "agent::AgentSelector",
      "ctrl-x f": "agent::FindInTranscript",
      "ctrl-x m": "agent::ModelSelector",
      "ctrl-x n": "workspace::NewThread",
      "ctrl-x p": "agent::CycleMode",
      "ctrl-x r": "agent::ResumeSession",
      "ctrl-x t": "agent::VariantSelector",
      "shift-tab": "agent::CycleAgent"
    }
  },
  {
    "context": "FleetControl",
    "bindings": {
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-shift-backspace": "workspace::CleanupTask",
      "ctrl-up": "ui::ScrollLineUp",
      "delete": "workspace::CleanupTask",
      "end": "ui::ScrollToBottom",
      "enter": "workspace::ControlNext",
      "home": "ui::ScrollToTop",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp"
    }
  },
  {
    "context": "Explorer",
    "bindings": {
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-z": "workspace::UndoFileOperation",
      "end": "ui::ScrollToBottom",
      "home": "ui::ScrollToTop",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp"
    }
  },
  {
    "context": "Herd",
    "bindings": {
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-up": "ui::ScrollLineUp",
      "end": "ui::ScrollToBottom",
      "home": "ui::ScrollToTop",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp"
    }
  },
  {
    "context": "Settings",
    "bindings": {
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-up": "ui::ScrollLineUp",
      "end": "ui::ScrollToBottom",
      "home": "ui::ScrollToTop",
      "pagedown": "ui::ScrollPageDown",
      "pageup": "ui::ScrollPageUp"
    }
  },
  {
    "context": "",
    "bindings": {
      "alt-f4": "mycoder::Quit",
      "ctrl-'": "workspace::ToolsLauncher",
      "ctrl-,": "workspace::OpenSettings",
      "ctrl--": "workspace::NavigateBack",
      "ctrl-.": "workspace::ToolsLauncher",
      "ctrl-0": "workspace::FocusCaptain",
      "ctrl-1": "workspace::ActivateProject1",
      "ctrl-2": "workspace::ActivateProject2",
      "ctrl-3": "workspace::ActivateProject3",
      "ctrl-4": "workspace::ActivateProject4",
      "ctrl-5": "workspace::ActivateProject5",
      "ctrl-6": "workspace::ActivateProject6",
      "ctrl-7": "workspace::ActivateProject7",
      "ctrl-8": "workspace::ActivateProject8",
      "ctrl-9": "workspace::ActivateProject9",
      "ctrl-\\": "workspace::SplitRight",
      "ctrl-`": "workspace::ToggleFloatingTerminal",
      "ctrl-alt-c": "workspace::CopyPathWithLine",
      "ctrl-alt-g": "workspace::ToggleLineage",
      "ctrl-alt-left": "workspace::SelectPrevThread",
      "ctrl-alt-right": "workspace::SelectNextThread",
      "ctrl-alt-shift-down": "workspace::NextProject",
      "ctrl-alt-shift-up": "workspace::PrevProject",
      "ctrl-f": "workspace::BufferSearch",
      "ctrl-h": "workspace::BufferReplace",
      "ctrl-i": "workspace::InlineEdit",
      "ctrl-j": "workspace::ToggleTerminal",
      "ctrl-k ctrl-c": "workspace::ProjectColor",
      "ctrl-k ctrl-s": "workspace::ShortcutSheet",
      "ctrl-k ctrl-t": "workspace::ThemeSelector",
      "ctrl-k ctrl-w": "workspace::CloseAllTabs",
      "ctrl-k shift-enter": "workspace::TogglePinTab",
      "ctrl-n": "workspace::NewTask",
      "ctrl-o": "workspace::ProjectSwitcher",
      "ctrl-p": "workspace::FileFinder",
      "ctrl-shift--": "workspace::NavigateForward",
      "ctrl-shift-1": "workspace::StageOne",
      "ctrl-shift-2": "workspace::StageTwo",
      "ctrl-shift-3": "workspace::StageThree",
      "ctrl-shift-a": "workspace::NewThread",
      "ctrl-shift-enter": "workspace::ToggleAgentFullScreen",
      "ctrl-shift-f": "workspace::ProjectSearch",
      "ctrl-shift-g": "workspace::ToggleGitPanel",
      "ctrl-shift-h": "workspace::ThreadHistory",
      "ctrl-shift-j": "workspace::ToggleChat",
      "ctrl-shift-m": "workspace::ToggleFleet",
      "ctrl-shift-n": "workspace::NewWindow",
      "ctrl-shift-p": "workspace::CommandPalette",
      "ctrl-shift-t": "workspace::RestoreClosedTab",
      "ctrl-shift-tab": "workspace::SelectPrevThread",
      "ctrl-shift-u": "workspace::ControlNext",
      "ctrl-tab": "workspace::SelectNextThread",
      "ctrl-w": "workspace::CloseTab",
      "ctrl-{": "workspace::SelectPrevTab",
      "ctrl-}": "workspace::SelectNextTab"
    }
  },
  {
    "context": "Terminal",
    "bindings": {
      "ctrl-+": "terminal::ZoomIn",
      "ctrl--": "terminal::ZoomOut",
      "ctrl-0": "terminal::ZoomReset",
      "ctrl-=": "terminal::ZoomIn",
      "ctrl-alt-shift-\\": "terminal::SplitDown",
      "ctrl-shift-\\": "terminal::Split",
      "ctrl-shift-a": "terminal::SelectAll",
      "ctrl-shift-c": "terminal::Copy",
      "ctrl-shift-f": "terminal::Find",
      "ctrl-shift-k": "terminal::Clear",
      "ctrl-shift-t": "terminal::NewTab",
      "ctrl-shift-v": "terminal::Paste",
      "ctrl-shift-w": "terminal::CloseTab",
      "shift-pagedown": "terminal::ScrollPageDown",
      "shift-pageup": "terminal::ScrollPageUp"
    }
  },
  {
    "context": "SearchTab",
    "bindings": {
      "ctrl-enter": "search_ui::OpenMatchToSide"
    }
  }
]"#;

/// Terminal context name (the last section of [`DEFAULT_KEYMAP_JSON`]).
pub const TERMINAL_CONTEXT: &str = "Terminal";

/// A gpui built-in action that cancels a lower-priority binding (like `null`). The key still reaches
/// the element.
pub const NO_ACTION: &str = "zed::NoAction";

/// ⌃ keys the terminal wants to deliver to the shell / TUI (those that become control characters).
/// If a global binding claims one, remove it only in the terminal context
/// ([`gpui::NoAction`] = `zed::NoAction`).
/// ⌃F (forward char), ⌃W (delete word), ⌃P / ⌃N (history), ⌃J (newline), ⌃K (delete to end of line),
/// etc. must reach the terminal instead of being taken by the global Finder / Close Tab / Toggle
/// Terminal / chord prefix.
fn is_terminal_control_chord(chord: &str) -> bool {
    let Some(key) = chord.strip_prefix("ctrl-") else {
        return false;
    };
    let mut characters = key.chars();
    let (Some(character), None) = (characters.next(), characters.next()) else {
        return false;
    };
    character.is_ascii_lowercase() || matches!(character, '[' | '\\' | ']' | '-' | '/')
}

/// Default keymap for this platform (JSON).
///
/// [`DEFAULT_KEYMAP_JSON`] is the single source of truth. The only adjustment made here is the
/// terminal passthrough: of the global ⌃ keys, those that become control characters are removed
/// only inside the terminal so they reach the shell. A chord (`ctrl-k ctrl-s`) waits on its ⌃K
/// prefix, so the whole chord is dropped.
pub fn default_keymap_json() -> String {
    let mut sections = parse(DEFAULT_KEYMAP_JSON).unwrap_or_default();
    let passthrough: Vec<String> = sections
        .iter()
        .filter(|section| section.context.is_empty())
        .flat_map(|section| section.bindings.keys())
        .filter(|keystrokes| {
            keystrokes
                .split_whitespace()
                .next()
                .is_some_and(is_terminal_control_chord)
        })
        .cloned()
        .collect();
    if let Some(terminal) = sections
        .iter_mut()
        .find(|section| section.context == TERMINAL_CONTEXT)
    {
        for keystrokes in passthrough {
            terminal
                .bindings
                .entry(keystrokes)
                .or_insert_with(|| NO_ACTION.to_string());
        }
    }
    serde_json::to_string_pretty(&sections).unwrap_or_else(|_| DEFAULT_KEYMAP_JSON.to_string())
}

#[cfg(test)]
mod linux_keymap_tests {
    use super::*;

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

#[cfg(test)]
mod tests {
    use super::*;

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
