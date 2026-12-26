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

/// Turn a keystroke into the label shown in the UI (`ctrl-shift-p` → `Ctrl+Shift+P`), in Linux
/// conventional notation.
///
/// The UI passes the same notation the keymap uses, so a hint can never advertise a key that is not
/// actually bound (the welcome screen once hardcoded `⌘O` and showed mac symbols on Linux,
/// 2026-08-22). `cmd` is the Super key on Linux, so it is spelled out rather than drawn as a mac
/// symbol.
pub fn keystroke_label(keystroke: &str) -> String {
    keystroke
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
      "ctrl-alt-shift-down": "editor::SelectColumnDown",
      "ctrl-alt-shift-left": "editor::SelectColumnLeft",
      "ctrl-alt-shift-right": "editor::SelectColumnRight",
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
      "ctrl-shift-\\": "editor::MatchBracket",
      "ctrl-shift-up": "editor::SelectColumnUp",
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

/// Terminal context name (the terminal section of [`DEFAULT_KEYMAP_JSON`]).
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
mod tests;
