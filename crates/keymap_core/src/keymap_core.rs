//! keymap_core — convert a JSON keymap with context predicates into gpui [`KeyBinding`]s.
//!
//! Format (mycoder's JSON keymap with contexts and action names):
//! ```json
//! [
//!   { "context": "Editor", "bindings": { "cmd-s": "editor::Save", "enter": "editor::Newline" } }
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
/// `Serialize` is needed to mechanically derive and write back the non-mac default keymap from the
/// mac version (§D4).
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
/// binding in section order. The palette can be opened anywhere, so showing ⌘T (new thread) that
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

/// Turn **one mac-style keystroke** into a display label for this platform.
///
/// The UI can just use the same `cmd-` notation as the default keymap; this module decides whether
/// to show `⌘O` or `Ctrl+O`. Hardcoding the symbol shows mac symbols on Windows / Linux (this
/// actually happened on the welcome screen, 2026-08-22).
///
/// `cmd-shift-p` → mac: `⌘⇧P` / Windows: `Ctrl+Shift+P`
pub fn keystroke_label(mac_keystroke: &str) -> String {
    keystroke_label_for(KeymapPlatform::current(), mac_keystroke)
}

pub fn keystroke_label_for(platform: KeymapPlatform, mac_keystroke: &str) -> String {
    match platform {
        KeymapPlatform::MacOs => pretty_keystroke(mac_keystroke),
        KeymapPlatform::Windows => {
            // Run the same conversion as the default keymap (so the label matches the real key)
            let converted = to_non_mac_keystroke(mac_keystroke)
                .unwrap_or_else(|| mac_keystroke.replace("cmd-", "ctrl-"));
            windows_keystroke(&converted)
        }
    }
}

/// Section-aware version of [`keystroke_label`]. In the terminal ([`TERMINAL_CONTEXT`]), `cmd-c`
/// becomes `Ctrl+Shift+C` on Windows / Linux (used for key hints in context menus).
pub fn keystroke_label_in(context: &str, mac_keystroke: &str) -> String {
    match KeymapPlatform::current() {
        KeymapPlatform::MacOs => pretty_keystroke(mac_keystroke),
        KeymapPlatform::Windows => {
            let converted = to_non_mac_keystroke_in(context, mac_keystroke)
                .unwrap_or_else(|| mac_keystroke.replace("cmd-", "ctrl-"));
            windows_keystroke(&converted)
        }
    }
}

/// Convert a keystroke to this platform's conventional notation (WINDOWS-PORT.md §D4).
///
/// mac uses symbols (`⌘⇧P`); Windows / Linux use spelled-out names (`Ctrl+Shift+P`). All palette
/// and menu key hints pass through here, so **one fix applies everywhere**.
pub fn pretty_keystroke_for(platform: KeymapPlatform, keystrokes: &str) -> String {
    match platform {
        KeymapPlatform::MacOs => pretty_keystroke(keystrokes),
        KeymapPlatform::Windows => windows_keystroke(keystrokes),
    }
}

/// Windows / Linux conventional notation (`ctrl-shift-p` → `Ctrl+Shift+P`).
fn windows_keystroke(keystrokes: &str) -> String {
    keystrokes
        .split_whitespace()
        .map(|chord| {
            let mut parts: Vec<String> = Vec::new();
            let mut key = "";
            for part in chord.split('-') {
                match part {
                    // Windows has no ⌘ equivalent. If `cmd-` remains in a keymap, it was written by
                    // the user, so show it as the Win key as-is.
                    "cmd" => parts.push("Win".to_string()),
                    "ctrl" => parts.push("Ctrl".to_string()),
                    "alt" => parts.push("Alt".to_string()),
                    "shift" => parts.push("Shift".to_string()),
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

/// Convert a keystroke to macOS-style symbols (`cmd-shift-p` → `⌘⇧P`, `cmd-k cmd-t` → `⌘K ⌘T`).
pub fn pretty_keystroke(keystrokes: &str) -> String {
    keystrokes
        .split_whitespace()
        .map(|chord| {
            let mut out = String::new();
            let mut key = "";
            for part in chord.split('-') {
                match part {
                    "cmd" => out.push('⌘'),
                    "ctrl" => out.push('⌃'),
                    "alt" => out.push('⌥'),
                    "shift" => out.push('⇧'),
                    "fn" => out.push_str("fn"),
                    other => key = other,
                }
            }
            let key = match key {
                "enter" => "⏎".to_string(),
                "escape" => "esc".to_string(),
                "space" => "Space".to_string(),
                "backspace" => "⌫".to_string(),
                "tab" => "Tab".to_string(),
                "left" => "←".to_string(),
                "right" => "→".to_string(),
                "up" => "↑".to_string(),
                "down" => "↓".to_string(),
                other if other.len() == 1 => other.to_uppercase(),
                other => {
                    // f2 → F2; everything else (symbols like { } -) stays as-is.
                    if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) {
                        other.to_uppercase()
                    } else {
                        other.to_string()
                    }
                }
            };
            format!("{out}{key}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Built-in default keymap (based on common macOS editing operations). Editing actions are in the
/// `editor` namespace, quitting is `mycoder`.
///
/// **The `Terminal` section must come last** (after the global section). gpui treats bindings with
/// no context as having "the same depth as the deepest context", and at equal depth **the binding
/// added later wins**. When the terminal has focus it is the deepest context, so its ⌘F loses to
/// the global ⌘F (buffer search) unless it is placed after it (it really did lose until
/// 2026-09-26).
pub const DEFAULT_KEYMAP_JSON: &str = r#"[
  {
    "context": "Editor",
    "bindings": {
      "backspace": "editor::Backspace",
      "delete": "editor::Delete",
      "enter": "editor::Newline",
      "shift-enter": "editor::InsertNewline",
      "left": "editor::MoveLeft",
      "right": "editor::MoveRight",
      "up": "editor::MoveUp",
      "down": "editor::MoveDown",
      "home": "editor::MoveToLineStart",
      "end": "editor::MoveToLineEnd",
      "cmd-left": "editor::MoveToLineStart",
      "cmd-right": "editor::MoveToLineEnd",
      "ctrl-a": "editor::MoveToLineStart",
      "ctrl-e": "editor::MoveToLineEnd",
      "shift-home": "editor::SelectToLineStart",
      "shift-end": "editor::SelectToLineEnd",
      "shift-cmd-left": "editor::SelectToLineStart",
      "shift-cmd-right": "editor::SelectToLineEnd",
      "shift-cmd-up": "editor::SelectToStart",
      "shift-cmd-down": "editor::SelectToEnd",
      "ctrl-n": "editor::MoveDown",
      "ctrl-p": "editor::MoveUp",
      "ctrl-f": "editor::MoveRight",
      "ctrl-b": "editor::MoveLeft",
      "ctrl-d": "editor::Delete",
      "ctrl-h": "editor::Backspace",
      "ctrl-k": "editor::DeleteToLineEnd",
      "cmd-backspace": "editor::DeleteToLineStart",
      "alt-delete": "editor::DeleteWordForward",
      "shift-left": "editor::SelectLeft",
      "shift-right": "editor::SelectRight",
      "shift-up": "editor::SelectUp",
      "shift-down": "editor::SelectDown",
      "cmd-a": "editor::SelectAll",
      "cmd-c": "editor::Copy",
      "cmd-x": "editor::Cut",
      "cmd-v": "editor::Paste",
      "cmd-z": "editor::Undo",
      "cmd-shift-z": "editor::Redo",
      "cmd-s": "workspace::SaveActive",
      "alt-shift-f": "workspace::Format",
      "cmd-enter": "agent::SubmitPrompt",
      "f12": "workspace::GoToDefinition",
      "f2": "workspace::Rename",
      "shift-f12": "workspace::FindReferences",
      "cmd-shift-o": "workspace::OutlineSymbols",
      "cmd-t": "workspace::WorkspaceSymbols",
      "f8": "workspace::NextDiagnostic",
      "shift-f8": "workspace::PrevDiagnostic",
      "f7": "workspace::NextHunk",
      "shift-f7": "workspace::PrevHunk",
      "ctrl-space": "workspace::TriggerCompletion",
      "cmd-k cmd-i": "workspace::ShowHover",
      "alt-left": "editor::MoveWordLeft",
      "alt-right": "editor::MoveWordRight",
      "shift-alt-left": "editor::SelectWordLeft",
      "shift-alt-right": "editor::SelectWordRight",
      "alt-backspace": "editor::DeleteWordBackward",
      "cmd-up": "editor::MoveToStart",
      "cmd-down": "editor::MoveToEnd",
      "alt-up": "editor::MoveLineUp",
      "alt-down": "editor::MoveLineDown",
      "shift-alt-up": "editor::DuplicateLineUp",
      "shift-alt-down": "editor::DuplicateLineDown",
      "cmd-shift-k": "editor::DeleteLine",
      "cmd-/": "editor::ToggleComment",
      "tab": "editor::TabIndent",
      "shift-tab": "editor::Outdent",
      "cmd-]": "editor::Indent",
      "cmd-[": "editor::Outdent",
      "cmd-d": "editor::SelectNext",
      "alt-z": "editor::ToggleSoftWrap",
      "cmd-shift-v": "editor::ToggleRenderedMarkdown",
      "ctrl-shift-[": "editor::Fold",
      "ctrl-shift-{": "editor::Fold",
      "ctrl-shift-]": "editor::Unfold",
      "ctrl-shift-}": "editor::Unfold",
      "ctrl-k ctrl-l": "editor::ToggleFold",
      "ctrl-k ctrl-0": "editor::UnfoldAll",
      "cmd-k v": "editor::ToggleSidePreview",
      "alt-cmd-k": "workspace::QuoteSelectionInThread",
      "ctrl-g": "workspace::GoToLine",
      "alt-cmd-up": "editor::AddCursorAbove",
      "alt-cmd-down": "editor::AddCursorBelow",
      "escape": "editor::Cancel",
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "ctrl-home": "ui::ScrollToTop",
      "ctrl-end": "ui::ScrollToBottom"
    }
  },
  {
    "context": "AgentPanel",
    "bindings": {
      "cmd-t": "workspace::NewThread",
      "cmd-w": "agent::CloseActiveThread",
      "cmd-f": "agent::FindInTranscript",
      "shift-tab": "agent::CycleAgent",
      "ctrl-alt-shift-tab": "agent::CycleAgentBackward",
      "ctrl-alt-shift-t": "agent::CycleVariantBackward",
      "cmd-x a": "agent::AgentSelector",
      "cmd-x m": "agent::ModelSelector",
      "cmd-x t": "agent::VariantSelector",
      "cmd-x p": "agent::CycleMode",
      "cmd-x n": "workspace::NewThread",
      "cmd-x r": "agent::ResumeSession",
      "cmd-x f": "agent::FindInTranscript",
      "cmd-a": "editor::SelectAll",
      "cmd-c": "editor::Copy",
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "home": "ui::ScrollToTop",
      "end": "ui::ScrollToBottom"
    }
  },
  {
    "context": "AgentPanel > Editor",
    "bindings": {
      "cmd-t": "workspace::NewThread",
      "shift-tab": "agent::CycleAgent",
      "ctrl-alt-shift-tab": "agent::CycleAgentBackward",
      "ctrl-alt-shift-t": "agent::CycleVariantBackward",
      "cmd-x a": "agent::AgentSelector",
      "cmd-x m": "agent::ModelSelector",
      "cmd-x t": "agent::VariantSelector",
      "cmd-x p": "agent::CycleMode",
      "cmd-x n": "workspace::NewThread",
      "cmd-x r": "agent::ResumeSession",
      "cmd-x f": "agent::FindInTranscript"
    }
  },
  {
    "context": "FleetControl",
    "bindings": {
      "enter": "workspace::ControlNext",
      "cmd-backspace": "workspace::CleanupTask",
      "delete": "workspace::CleanupTask",
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "home": "ui::ScrollToTop",
      "end": "ui::ScrollToBottom"
    }
  },
  {
    "context": "Explorer",
    "bindings": {
      "cmd-z": "workspace::UndoFileOperation",
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "home": "ui::ScrollToTop",
      "end": "ui::ScrollToBottom"
    }
  },
  {
    "context": "Herd",
    "bindings": {
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "home": "ui::ScrollToTop",
      "end": "ui::ScrollToBottom"
    }
  },
  {
    "context": "Settings",
    "bindings": {
      "pageup": "ui::ScrollPageUp",
      "pagedown": "ui::ScrollPageDown",
      "ctrl-up": "ui::ScrollLineUp",
      "ctrl-down": "ui::ScrollLineDown",
      "home": "ui::ScrollToTop",
      "end": "ui::ScrollToBottom"
    }
  },
  {
    "bindings": {
      "cmd-p": "workspace::FileFinder",
      "cmd-shift-p": "workspace::CommandPalette",
      "cmd-.": "workspace::ToolsLauncher",
      "cmd-'": "workspace::ToolsLauncher",
      "cmd-k cmd-s": "workspace::ShortcutSheet",
      "cmd-o": "workspace::ProjectSwitcher",
      "cmd-f": "workspace::BufferSearch",
      "cmd-alt-f": "workspace::BufferReplace",
      "cmd-shift-f": "workspace::ProjectSearch",
      "cmd-shift-t": "workspace::RestoreClosedTab",
      "cmd-alt-c": "workspace::CopyPathWithLine",
      "cmd-k cmd-w": "workspace::CloseAllTabs",
      "cmd-k shift-enter": "workspace::TogglePinTab",
      "cmd-k cmd-t": "workspace::ThemeSelector",
      "cmd-k cmd-c": "workspace::ProjectColor",
      "cmd-j": "workspace::ToggleTerminal",
      "ctrl-`": "workspace::ToggleFloatingTerminal",
      "cmd-i": "workspace::InlineEdit",
      "cmd-\\": "workspace::SplitRight",
      "ctrl-shift-g": "workspace::ToggleGitPanel",
      "cmd-w": "workspace::CloseTab",
      "cmd-}": "workspace::SelectNextTab",
      "cmd-{": "workspace::SelectPrevTab",
      "cmd-shift-a": "workspace::NewThread",
      "cmd-shift-enter": "workspace::ToggleAgentFullScreen",
      "cmd-shift-m": "workspace::ToggleFleet",
      "cmd-shift-j": "workspace::ToggleChat",
      "cmd-n": "workspace::NewTask",
      "cmd-shift-1": "workspace::StageOne",
      "cmd-shift-2": "workspace::StageTwo",
      "cmd-shift-3": "workspace::StageThree",
      "cmd-shift-g": "workspace::ToggleLineage",
      "cmd-shift-u": "workspace::ControlNext",
      "cmd-0": "workspace::FocusCaptain",
      "cmd-shift-h": "workspace::ThreadHistory",
      "cmd-alt-right": "workspace::SelectNextThread",
      "cmd-alt-left": "workspace::SelectPrevThread",
      "ctrl-tab": "workspace::SelectNextThread",
      "ctrl-shift-tab": "workspace::SelectPrevThread",
      "cmd-shift-n": "workspace::NewWindow",
      "cmd-1": "workspace::ActivateProject1",
      "cmd-2": "workspace::ActivateProject2",
      "cmd-3": "workspace::ActivateProject3",
      "cmd-4": "workspace::ActivateProject4",
      "cmd-5": "workspace::ActivateProject5",
      "cmd-6": "workspace::ActivateProject6",
      "cmd-7": "workspace::ActivateProject7",
      "cmd-8": "workspace::ActivateProject8",
      "cmd-9": "workspace::ActivateProject9",
      "ctrl-cmd-down": "workspace::NextProject",
      "ctrl-cmd-up": "workspace::PrevProject",
      "ctrl--": "workspace::NavigateBack",
      "ctrl-shift--": "workspace::NavigateForward",
      "cmd-,": "workspace::OpenSettings",
      "cmd-m": "workspace::Minimize",
      "cmd-h": "workspace::Hide",
      "cmd-alt-h": "workspace::HideOthers",
      "cmd-q": "mycoder::Quit"
    }
  },
  {
    "context": "Terminal",
    "bindings": {
      "cmd-a": "terminal::SelectAll",
      "cmd-c": "terminal::Copy",
      "cmd-f": "terminal::Find",
      "cmd-k": "terminal::Clear",
      "cmd-t": "terminal::NewTab",
      "cmd-v": "terminal::Paste",
      "cmd-w": "terminal::CloseTab",
      "cmd-\\": "terminal::Split",
      "cmd-shift-\\": "terminal::SplitDown",
      "cmd-=": "terminal::ZoomIn",
      "cmd-+": "terminal::ZoomIn",
      "cmd--": "terminal::ZoomOut",
      "cmd-0": "terminal::ZoomReset",
      "shift-pageup": "terminal::ScrollPageUp",
      "shift-pagedown": "terminal::ScrollPageDown"
    }
  }
]"#;

/// Platform that selects the default keymap and symbol notation (WINDOWS-PORT.md §D4).
///
/// Linux shares the Windows side (`ctrl-` bindings, VSCode conventions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapPlatform {
    MacOs,
    /// Windows and Linux.
    Windows,
}

impl KeymapPlatform {
    pub fn current() -> KeymapPlatform {
        KeymapPlatform::Windows
    }
}

/// Bindings too mac-specific to keep on non-mac (**dropped** there).
///
/// - `ctrl-a` / `ctrl-e`: emacs-style line start/end. **`ctrl-a` collides with SelectAll** and is
///   not a Windows convention anyway. `home` / `end` already do the same, so nothing is lost.
/// - `cmd-left` / `cmd-right`: same (on Windows `ctrl-left/right` means "by word").
/// - `shift-cmd-left` / `shift-cmd-right`: select to line start/end. Windows' `ctrl-shift-left/right`
///   selects by word, so these are dropped and `shift-home` / `shift-end` take over.
/// - `ctrl-n/p/f/b/d/h`: emacs-style cursor movement/deletion in macOS text fields. On Windows they
///   collide with `ctrl-p` (Finder) / `ctrl-f` (search) / `ctrl-d` (next matching word) /
///   `ctrl-h` (replace); arrows, Delete, and Backspace already do the same, so nothing is lost.
/// - `cmd-h` / `cmd-alt-h`: Hide / Hide Others are **macOS-only concepts**.
/// - `cmd-m`: Minimize. On Windows the title bar handles that, and `ctrl-m` means something else.
const NON_MAC_DROPPED: &[&str] = &[
    "ctrl-a",
    "ctrl-e",
    "cmd-left",
    "cmd-right",
    "cmd-h",
    "cmd-alt-h",
    "cmd-m",
    "shift-cmd-left",
    "shift-cmd-right",
    "ctrl-n",
    "ctrl-p",
    "ctrl-f",
    "ctrl-b",
    "ctrl-d",
    "ctrl-h",
];

/// Explicit replacements for anything mechanical conversion (`cmd-` → `ctrl-`) gets wrong.
/// **Follows VSCode.**
///
/// Anything not listed here is fine with a simple `cmd-` → `ctrl-` conversion.
const NON_MAC_REPLACEMENTS: &[(&str, &str)] = &[
    // Word-level move/select/delete uses ctrl on Windows (alt on mac)
    ("alt-left", "ctrl-left"),
    ("alt-right", "ctrl-right"),
    ("shift-alt-left", "ctrl-shift-left"),
    ("shift-alt-right", "ctrl-shift-right"),
    ("alt-backspace", "ctrl-backspace"),
    ("alt-delete", "ctrl-delete"),
    // Start/end of document (add shift for selection)
    ("cmd-up", "ctrl-home"),
    ("cmd-down", "ctrl-end"),
    ("shift-cmd-up", "ctrl-shift-home"),
    ("shift-cmd-down", "ctrl-shift-end"),
    // Delete to line start/end. VSCode on Windows has no default for this, and a plain conversion
    // would collide with ctrl-backspace (delete word) / ctrl-k (chord prefix), so shift it. A
    // mycoder-specific binding.
    ("cmd-backspace", "ctrl-shift-backspace"),
    ("ctrl-k", "ctrl-shift-delete"),
    // Multiple cursors (VSCode on Windows uses ctrl-alt-up/down)
    ("alt-cmd-up", "ctrl-alt-up"),
    ("alt-cmd-down", "ctrl-alt-down"),
    // Editor vertical scroll to start/end (⌃Home/⌃End, 2026-11-25). On non-mac, ctrl-home/end means
    // document start/end (the conversion of ⌘↑/⌘↓, VSCode convention), so shift these.
    // VSCode has no default for the equivalent, so this is a mycoder-specific binding.
    ("ctrl-home", "ctrl-alt-home"),
    ("ctrl-end", "ctrl-alt-end"),
    // Replace is ctrl-h in VSCode on Windows (a plain conversion would give ctrl-alt-f)
    ("cmd-alt-f", "ctrl-h"),
    // Quit follows the Windows convention
    ("cmd-q", "alt-f4"),
    // Next/previous project. A plain conversion would collide with ctrl-alt-up/down (multiple
    // cursors), so shift it. VSCode has no equivalent to copy, so this is a mycoder-specific
    // binding.
    ("ctrl-cmd-down", "ctrl-alt-shift-down"),
    ("ctrl-cmd-up", "ctrl-alt-shift-up"),
    // Terminal font zoom (⌘+/⌘−/⌘0). The terminal-context cmd→ctrl-shift rule (which protects
    // ⌃C etc.) would give ctrl-shift-=, but zoom follows Windows Terminal / VSCode: ctrl-= / ctrl+−
    // / ctrl-0.
    ("cmd-=", "ctrl-="),
    ("cmd-+", "ctrl-+"),
    ("cmd--", "ctrl--"),
    // Collapse/expand the lineage band (⌘⇧G, FLEET §7). A plain conversion maps it to the same
    // ctrl-shift-g as the Git panel (mac's ⌃⇧G), and one silently disappears. VSCode has no
    // equivalent, so this is a mycoder-specific binding.
    ("cmd-shift-g", "ctrl-alt-g"),
];

/// A gpui built-in action that cancels a lower-priority binding (like `null`). The key still reaches
/// the element.
pub const NO_ACTION: &str = "zed::NoAction";

/// Binds added only on non-mac (no mac counterpart; a staple of that OS).
const NON_MAC_ADDITIONS: &[(&str, &str, &str)] = &[
    // Windows traditionally uses ctrl-y for Redo; keep it alongside ctrl-shift-z (the mechanical
    // conversion result).
    ("Editor", "ctrl-y", "editor::Redo"),
    // opencode CLI convention (user request): ⌃⇧T switches to the **next model variant** (thinking
    // effort) in the Agent panel, cycling through what the agent advertises. mac has no binding
    // for it; ⌃T keeps its mechanical conversion there (⌘T = NewThread).
    ("AgentPanel", "ctrl-shift-t", "agent::CycleVariant"),
    ("AgentPanel > Editor", "ctrl-shift-t", "agent::CycleVariant"),
];

/// Terminal context name (the last section of [`DEFAULT_KEYMAP_JSON`]).
pub const TERMINAL_CONTEXT: &str = "Terminal";

/// Convert one keystroke for non-mac within its section (`context`).
///
/// **Only the terminal maps `cmd-X` → `ctrl-shift-X`** (Windows Terminal / GNOME Terminal
/// conventions). Using the mechanical `ctrl-X` would steal ⌃C (SIGINT), ⌃V, ⌃F, ⌃K, and ⌃A from
/// the shell.
fn to_non_mac_keystroke_in(context: &str, keystroke: &str) -> Option<String> {
    if context == TERMINAL_CONTEXT {
        if let Some(key) = keystroke.strip_prefix("cmd-") {
            return Some(format!("ctrl-shift-{key}"));
        }
    }
    to_non_mac_keystroke(keystroke)
}

/// ⌃ keys the terminal wants to deliver to the shell / TUI (those that become control characters).
/// If a global non-mac binding claims one, remove it only in the terminal context
/// ([`gpui::NoAction`] = `zed::NoAction`).
/// ⌃F (forward char), ⌃W (delete word), ⌃P / ⌃N (history), ⌃J (newline), ⌃K (delete to end of line),
/// etc. failed to reach the terminal (they were taken by the global Finder / Close Tab / Toggle
/// Terminal / chord prefix).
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

/// Convert one keystroke for non-mac. Returns `None` if it should be dropped.
fn to_non_mac_keystroke(keystroke: &str) -> Option<String> {
    if NON_MAC_DROPPED.contains(&keystroke) {
        return None;
    }
    if let Some((_, replacement)) = NON_MAC_REPLACEMENTS
        .iter()
        .find(|(mac, _)| *mac == keystroke)
    {
        return Some((*replacement).to_string());
    }
    Some(keystroke.replace("cmd-", "ctrl-"))
}

/// Default keymap for this platform (JSON).
///
/// **The mac version ([`DEFAULT_KEYMAP_JSON`]) is the only source of truth**; the non-mac version is
/// mechanically derived from it. Maintaining two JSON files by hand always ends with only one of
/// them being fixed, so keep the differences only in the three tables above.
///
/// Collisions (two mac bindings mapping to the same non-mac key so one silently disappears) are
/// caught by a unit test.
pub fn default_keymap_json(platform: KeymapPlatform) -> String {
    if platform == KeymapPlatform::MacOs {
        return DEFAULT_KEYMAP_JSON.to_string();
    }
    let mut sections = parse(DEFAULT_KEYMAP_JSON).unwrap_or_default();
    for section in &mut sections {
        let mut translated = BTreeMap::new();
        for (keystroke, action) in &section.bindings {
            if let Some(converted) = to_non_mac_keystroke_in(&section.context, keystroke) {
                translated.insert(converted, action.clone());
            }
        }
        for (context, keystroke, action) in NON_MAC_ADDITIONS {
            if section.context == *context {
                translated.insert((*keystroke).to_string(), (*action).to_string());
            }
        }
        section.bindings = translated;
    }
    // Of the global ⌃ keys, those that become control characters are removed only inside the
    // terminal so they reach the shell. A chord (`ctrl-k ctrl-s`) waits on its ⌃K prefix, so drop
    // the whole chord.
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
mod windows_keymap_tests {
    use super::*;

    fn windows_sections() -> Vec<KeymapSection> {
        parse(&default_keymap_json(KeymapPlatform::Windows)).expect("non-mac default keymap parses")
    }

    /// The non-mac keymap carries the opencode-style Agent panel keys: ⌃⇧T cycles to the next
    /// model **variant** (a non-mac-only addition), ⌃X M opens the model menu, Shift+Tab cycles
    /// the agent — and ⌃T keeps its mechanical conversion (⌘T = NewThread, not overwritten).
    #[test]
    fn non_mac_agent_panel_binds_the_opencode_style_keys() {
        let sections = parse(&default_keymap_json(KeymapPlatform::Windows))
            .expect("non-mac default keymap parses");
        for context in ["AgentPanel", "AgentPanel > Editor"] {
            let section = sections
                .iter()
                .find(|section| section.context == context)
                .unwrap_or_else(|| panic!("missing section `{context}`"));
            assert_eq!(
                section.bindings.get("ctrl-shift-t").map(String::as_str),
                Some("agent::CycleVariant"),
                "`{context}`: ctrl-shift-t must cycle the variant"
            );
            assert_eq!(
                section.bindings.get("ctrl-t").map(String::as_str),
                Some("workspace::NewThread"),
                "`{context}`: ctrl-t stays NewThread"
            );
            assert_eq!(
                section
                    .bindings
                    .get("ctrl-alt-shift-tab")
                    .map(String::as_str),
                Some("agent::CycleAgentBackward"),
                "`{context}`: ctrl-alt-shift-tab must cycle the agent backwards"
            );
            assert_eq!(
                section.bindings.get("ctrl-alt-shift-t").map(String::as_str),
                Some("agent::CycleVariantBackward"),
                "`{context}`: ctrl-alt-shift-t must cycle the variant backwards"
            );
            assert_eq!(
                section.bindings.get("ctrl-x a").map(String::as_str),
                Some("agent::AgentSelector"),
                "`{context}`: ctrl-x a must open the agent menu"
            );
            assert_eq!(
                section.bindings.get("ctrl-x m").map(String::as_str),
                Some("agent::ModelSelector"),
                "`{context}`: ctrl-x m must open the model menu"
            );
            assert_eq!(
                section.bindings.get("ctrl-x t").map(String::as_str),
                Some("agent::VariantSelector"),
                "`{context}`: ctrl-x t must open the variant menu"
            );
            assert_eq!(
                section.bindings.get("ctrl-x p").map(String::as_str),
                Some("agent::CycleMode"),
                "`{context}`: ctrl-x p must cycle the permission mode"
            );
            assert_eq!(
                section.bindings.get("ctrl-x r").map(String::as_str),
                Some("agent::ResumeSession"),
                "`{context}`: ctrl-x r must resume the session"
            );
            assert_eq!(
                section.bindings.get("shift-tab").map(String::as_str),
                Some("agent::CycleAgent"),
                "`{context}`: shift-tab must cycle the agent"
            );
        }
        // mac keeps its own conventions: ⌘T stays NewThread everywhere and ⌘⇧T (restore closed
        // tab/thread) is untouched — the variant cycle is non-mac-only.
        let mac = parse(DEFAULT_KEYMAP_JSON).expect("mac default keymap parses");
        for context in ["AgentPanel", "AgentPanel > Editor"] {
            let section = mac
                .iter()
                .find(|section| section.context == context)
                .unwrap_or_else(|| panic!("missing section `{context}`"));
            assert_eq!(
                section.bindings.get("cmd-t").map(String::as_str),
                Some("workspace::NewThread"),
                "`{context}`: mac cmd-t stays NewThread"
            );
            assert!(
                !section.bindings.contains_key("cmd-shift-t"),
                "`{context}`: mac cmd-shift-t is not redefined"
            );
            assert_eq!(
                section.bindings.get("cmd-x m").map(String::as_str),
                Some("agent::ModelSelector"),
                "`{context}`: mac cmd-x m opens the model menu"
            );
        }
    }

    /// **The most important test**: make sure two mac bindings don't collapse onto the same Windows
    /// key, causing one to silently disappear. BTreeMap overwrites with the later value, so without
    /// this test the symptom would be "some key mysteriously doesn't work".
    #[test]
    fn no_two_mac_bindings_collapse_onto_one_windows_key() {
        for section in parse(DEFAULT_KEYMAP_JSON).expect("mac default keymap") {
            let mut seen: BTreeMap<String, String> = BTreeMap::new();
            for (keystroke, action) in &section.bindings {
                let Some(converted) = to_non_mac_keystroke_in(&section.context, keystroke) else {
                    continue;
                };
                if let Some(previous) = seen.insert(converted.clone(), keystroke.clone()) {
                    panic!(
                        "in context `{}`, `{previous}` and `{keystroke}` both map to `{converted}` \
                         (one silently disappears). Disambiguate in NON_MAC_REPLACEMENTS. \
                         action: {action}",
                        section.context
                    );
                }
            }
        }
    }

    /// Actions **intentionally** dropped on non-mac. They are macOS-only concepts, so no
    /// alternative key is provided.
    const INTENTIONALLY_UNBOUND_ON_NON_MAC: &[&str] = &[
        "workspace::Hide",       // hide the app = a macOS concept
        "workspace::HideOthers", // same
        "workspace::Minimize",   // on Windows the title bar handles this
    ];

    /// Make sure dropping a binding hasn't **accidentally** made its action unreachable.
    ///
    /// E.g. dropping `ctrl-a` (mac's emacs-style line start) loses nothing because `home` does the
    /// same. `workspace::Hide`, on the other hand, is intentionally dropped with no alternative, so
    /// it goes in the allowlist above.
    #[test]
    fn dropping_mac_only_bindings_loses_no_action() {
        let mac = parse(DEFAULT_KEYMAP_JSON).expect("mac default keymap");
        let windows = windows_sections();
        // Reachable = bound **anywhere** in the non-mac keymap: an action whose per-section key was
        // intentionally replaced (⌘T = NewThread → ⌃T = VariantSelector in the Agent panel, see
        // `NON_MAC_ADDITIONS`) still counts as long as another key carries it (⌘⇧A / ctrl-shift-a).
        let reachable_everywhere: std::collections::BTreeSet<&String> = windows
            .iter()
            .flat_map(|section| section.bindings.values())
            .collect();
        for (index, section) in mac.iter().enumerate() {
            let reachable: std::collections::BTreeSet<&String> =
                windows[index].bindings.values().collect();
            for action in section.bindings.values() {
                if INTENTIONALLY_UNBOUND_ON_NON_MAC.contains(&action.as_str()) {
                    assert!(
                        !reachable.contains(action),
                        "`{action}` should be dropped as macOS-only but remains on non-mac"
                    );
                    continue;
                }
                assert!(
                    reachable.contains(action) || reachable_everywhere.contains(action),
                    "`{action}` is unreachable on non-mac (context `{}`). \
                     If intentional, add it to INTENTIONALLY_UNBOUND_ON_NON_MAC",
                    section.context
                );
            }
        }
    }

    #[test]
    fn windows_defaults_follow_vscode_conventions() {
        let sections = windows_sections();
        let editor = &sections[0].bindings;
        // ctrl-a is SelectAll; make sure mac's emacs-style ctrl-a (line start) doesn't steal it
        assert_eq!(
            editor.get("ctrl-a").map(String::as_str),
            Some("editor::SelectAll")
        );
        assert_eq!(
            editor.get("ctrl-s").map(String::as_str),
            Some("workspace::SaveActive")
        );
        // Word-level keys are on ctrl (moved from mac's alt side)
        assert_eq!(
            editor.get("ctrl-left").map(String::as_str),
            Some("editor::MoveWordLeft")
        );
        // Start/end of document
        assert_eq!(
            editor.get("ctrl-home").map(String::as_str),
            Some("editor::MoveToStart")
        );
        // On Windows, ctrl-y also works for Redo
        assert_eq!(
            editor.get("ctrl-y").map(String::as_str),
            Some("editor::Redo")
        );
        assert_eq!(
            editor.get("ctrl-shift-z").map(String::as_str),
            Some("editor::Redo")
        );
        // home/end cover line start/end (nothing is lost by dropping cmd-left/right)
        assert_eq!(
            editor.get("home").map(String::as_str),
            Some("editor::MoveToLineStart")
        );

        // Palette, Finder, etc. are in the global section (no context)
        let global = sections
            .iter()
            .find(|section| section.context.is_empty())
            .expect("global section");
        assert_eq!(
            global.bindings.get("ctrl-shift-p").map(String::as_str),
            Some("workspace::CommandPalette")
        );
        assert_eq!(
            global.bindings.get("ctrl-p").map(String::as_str),
            Some("workspace::FileFinder")
        );
        // Replace is ctrl-h like VSCode on Windows (a plain conversion gives ctrl-alt-f)
        assert_eq!(
            global.bindings.get("ctrl-h").map(String::as_str),
            Some("workspace::BufferReplace")
        );
        // Quit follows the Windows convention
        assert_eq!(
            global.bindings.get("alt-f4").map(String::as_str),
            Some("mycoder::Quit")
        );
    }

    /// Scroll keys live in the surface contexts (AgentPanel / FleetControl / Explorer / Herd /
    /// Settings) and **must not go in the global no-context section** (gpui resolves no-context
    /// bindings at the same depth as the deepest context, so global ones would hijack the editor's
    /// home / end and PageUp). In the terminal, Shift+PageUp/PageDown move the scrollback, while
    /// plain PageUp/PageDown have no binding and reach the shell / TUI unchanged.
    #[test]
    fn scroll_keys_are_per_context_and_terminal_scrollback_is_shifted() {
        let sections = windows_sections();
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

        // Editor scrolling (2026-11-25): PageUp/PageDown and ⌃↑/⌃↓ pass through unchanged.
        // Start/end uses mac's ⌃Home/⌃End, but on non-mac ctrl-home/end means document start/end
        // (VSCode convention), so these are shifted to ctrl-alt (NON_MAC_REPLACEMENTS).
        for (key, action) in [
            ("pageup", "ui::ScrollPageUp"),
            ("pagedown", "ui::ScrollPageDown"),
            ("ctrl-up", "ui::ScrollLineUp"),
            ("ctrl-down", "ui::ScrollLineDown"),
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
    /// Windows spellings. emacs-style ctrl-n/p/f/b/d/h conflict with standard Windows keys and are
    /// removed from Editor.
    #[test]
    fn edge_selection_and_deletion_keys_follow_vscode_on_windows() {
        let sections = windows_sections();
        let editor = &sections[0].bindings;
        assert_eq!(
            editor.get("shift-home").map(String::as_str),
            Some("editor::SelectToLineStart")
        );
        assert_eq!(
            editor.get("ctrl-shift-home").map(String::as_str),
            Some("editor::SelectToStart")
        );
        assert_eq!(
            editor.get("ctrl-shift-end").map(String::as_str),
            Some("editor::SelectToEnd")
        );
        assert_eq!(
            editor.get("ctrl-delete").map(String::as_str),
            Some("editor::DeleteWordForward")
        );
        assert_eq!(
            editor.get("ctrl-shift-backspace").map(String::as_str),
            Some("editor::DeleteToLineStart")
        );
        assert_eq!(
            editor.get("ctrl-shift-delete").map(String::as_str),
            Some("editor::DeleteToLineEnd")
        );
        // Word-level Windows keys aren't stolen by line start/end bindings
        assert_eq!(
            editor.get("ctrl-shift-left").map(String::as_str),
            Some("editor::SelectWordLeft")
        );
        assert_eq!(
            editor.get("ctrl-backspace").map(String::as_str),
            Some("editor::DeleteWordBackward")
        );
        // emacs-style ones are dropped (ctrl-d stays SelectNext, ctrl-k stays free as a chord
        // prefix)
        assert_eq!(
            editor.get("ctrl-d").map(String::as_str),
            Some("editor::SelectNext")
        );
        for key in ["ctrl-n", "ctrl-p", "ctrl-f", "ctrl-b", "ctrl-h", "ctrl-k"] {
            assert!(
                !editor.contains_key(key),
                "`{key}` should not remain in Windows Editor"
            );
        }
    }

    /// Inside the terminal, app actions use the Windows / Linux convention (Ctrl+Shift+letter),
    /// while ⌃ + letter reaches the shell / TUI (not swallowed by global ⌃F, ⌃W, ⌃P, ⌃J, etc.).
    #[test]
    fn terminal_keys_on_windows_use_ctrl_shift_and_leave_control_keys_to_the_shell() {
        let sections = windows_sections();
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
            "ctrl-k ctrl-s",
            "ctrl-k ctrl-t",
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
    }

    #[test]
    fn terminal_labels_follow_the_terminal_conversion() {
        assert_eq!(
            to_non_mac_keystroke_in(TERMINAL_CONTEXT, "cmd-c").as_deref(),
            Some("ctrl-shift-c")
        );
        // Outside the terminal, behavior is unchanged.
        assert_eq!(
            to_non_mac_keystroke_in("Editor", "cmd-c").as_deref(),
            Some("ctrl-c")
        );
        assert!(!default_keymap_json(KeymapPlatform::MacOs).contains(NO_ACTION));
    }

    /// Don't bring macOS-only concepts to non-mac.
    #[test]
    fn macos_only_concepts_are_dropped() {
        let json = default_keymap_json(KeymapPlatform::Windows);
        assert!(
            !json.contains("workspace::Hide\""),
            "Hide is a macOS-only concept"
        );
        assert!(
            !json.contains("workspace::HideOthers"),
            "HideOthers is a macOS-only concept"
        );
        // no `cmd-` remains
        assert!(
            !json.contains("\"cmd-"),
            "non-mac default still contains cmd-"
        );
    }

    /// **Not a single character changes on the mac side** (§D8).
    #[test]
    fn macos_default_is_returned_verbatim() {
        assert_eq!(
            default_keymap_json(KeymapPlatform::MacOs),
            DEFAULT_KEYMAP_JSON
        );
    }

    #[test]
    fn windows_keystrokes_are_spelled_out() {
        assert_eq!(
            pretty_keystroke_for(KeymapPlatform::Windows, "ctrl-shift-p"),
            "Ctrl+Shift+P"
        );
        assert_eq!(
            pretty_keystroke_for(KeymapPlatform::Windows, "ctrl-s"),
            "Ctrl+S"
        );
        assert_eq!(
            pretty_keystroke_for(KeymapPlatform::Windows, "alt-f4"),
            "Alt+F4"
        );
        assert_eq!(pretty_keystroke_for(KeymapPlatform::Windows, "f2"), "F2");
        assert_eq!(
            pretty_keystroke_for(KeymapPlatform::Windows, "ctrl-k ctrl-i"),
            "Ctrl+K Ctrl+I"
        );
        // The mac side keeps its symbols
        assert_eq!(
            pretty_keystroke_for(KeymapPlatform::MacOs, "cmd-shift-p"),
            "⌘⇧P"
        );
    }

    /// A label looked up from the UI with `cmd-` notation must match the key **actually pressed** on
    /// that platform. (The welcome screen hardcoded `⌘O`, showing mac symbols on Windows,
    /// 2026-08-22.)
    #[test]
    fn keystroke_labels_match_what_the_user_actually_presses() {
        assert_eq!(keystroke_label_for(KeymapPlatform::MacOs, "cmd-o"), "⌘O");
        assert_eq!(
            keystroke_label_for(KeymapPlatform::Windows, "cmd-o"),
            "Ctrl+O"
        );
        assert_eq!(
            keystroke_label_for(KeymapPlatform::Windows, "cmd-shift-p"),
            "Ctrl+Shift+P"
        );
        // Labels for entries in the replacement table follow that table too (label matches real key)
        assert_eq!(
            keystroke_label_for(KeymapPlatform::Windows, "cmd-alt-f"),
            "Ctrl+H"
        );
        assert_eq!(
            keystroke_label_for(KeymapPlatform::Windows, "cmd-q"),
            "Alt+F4"
        );
    }

    /// Label inserted into locale's `%{key}` (WINDOWS-PORT.md, "mac symbols embedded in locale").
    /// On mac it matches the symbol hardcoded in locale before the change; on Windows it is the key
    /// that actually works.
    #[test]
    fn locale_shortcut_labels() {
        let cases = [
            ("cmd-w", "⌘W", "Ctrl+W"),
            ("cmd-shift-enter", "⌘⇧⏎", "Ctrl+Shift+Enter"),
            ("enter", "⏎", "Enter"),
            ("shift-enter", "⇧⏎", "Shift+Enter"),
            ("cmd-enter", "⌘⏎", "Ctrl+Enter"),
            ("cmd-k shift-enter", "⌘K ⇧⏎", "Ctrl+K Shift+Enter"),
            ("cmd-\\", "⌘\\", "Ctrl+\\"),
            ("ctrl-shift-g", "⌃⇧G", "Ctrl+Shift+G"),
            // On Windows the lineage band is moved to ctrl-alt-g to avoid colliding with the Git
            // panel
            ("cmd-shift-g", "⌘⇧G", "Ctrl+Alt+G"),
            ("alt-z", "⌥Z", "Alt+Z"),
            ("backspace", "⌫", "Backspace"),
            ("cmd-0", "⌘0", "Ctrl+0"),
        ];
        for (keystroke, mac, windows) in cases {
            assert_eq!(keystroke_label_for(KeymapPlatform::MacOs, keystroke), mac);
            assert_eq!(
                keystroke_label_for(KeymapPlatform::Windows, keystroke),
                windows
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_lookup_and_pretty_print() {
        let sections = parse(DEFAULT_KEYMAP_JSON).expect("default keymap parses");
        // Reverse lookup (command palette key hints, M13).
        let key = key_for_action(&sections, "workspace::FileFinder").expect("⌘P exists");
        assert_eq!(key, "cmd-p");
        assert!(key_for_action(&sections, "workspace::nonexistent").is_none());
        // Prefer keys that work everywhere (⌘T only inside an Agent tab, ⏎ only inside a Fleet
        // list).
        assert_eq!(
            key_for_action(&sections, "workspace::NewThread").as_deref(),
            Some("cmd-shift-a")
        );
        assert_eq!(
            key_for_action(&sections, "workspace::ControlNext").as_deref(),
            Some("cmd-shift-u")
        );
        // If it only exists with a context, return that one.
        assert_eq!(
            key_for_action(&sections, "workspace::WorkspaceSymbols").as_deref(),
            Some("cmd-t")
        );
        // Symbol notation.
        assert_eq!(pretty_keystroke("cmd-shift-p"), "⌘⇧P");
        assert_eq!(pretty_keystroke("cmd-k cmd-t"), "⌘K ⌘T");
        assert_eq!(pretty_keystroke("ctrl-shift-g"), "⌃⇧G");
        assert_eq!(pretty_keystroke("f2"), "F2");
        assert_eq!(pretty_keystroke("alt-enter"), "⌥⏎");
        assert_eq!(pretty_keystroke("cmd-}"), "⌘}");
    }

    #[test]
    fn parses_sections_and_bindings() {
        let sections = parse(DEFAULT_KEYMAP_JSON).expect("default keymap parses");
        assert_eq!(sections.len(), 9);
        assert_eq!(sections[0].context, "Editor");
        // ⌘S is on the workspace side because of the format-on-save hook (M11).
        assert_eq!(
            sections[0].bindings.get("cmd-s").map(String::as_str),
            Some("workspace::SaveActive")
        );
        // The second section is AgentPanel (⌘W closes the active thread; when the transcript has
        // focus, ⌘A / ⌘C select and copy output).
        assert_eq!(sections[1].context, "AgentPanel");
        assert_eq!(
            sections[1].bindings.get("cmd-w").map(String::as_str),
            Some("agent::CloseActiveThread")
        );
        assert_eq!(
            sections[1].bindings.get("cmd-a").map(String::as_str),
            Some("editor::SelectAll")
        );
        assert_eq!(
            sections[1].bindings.get("cmd-c").map(String::as_str),
            Some("editor::Copy")
        );
        // ⌘T = new thread (the counterpart of ⌘W closing; same as the terminal's ⌘T / ⌘W). The
        // input field is an Editor, so put it after the editor's ⌘T (symbol search) in the third
        // section, "AgentPanel > Editor", so it wins.
        assert_eq!(
            sections[1].bindings.get("cmd-t").map(String::as_str),
            Some("workspace::NewThread")
        );
        assert_eq!(sections[2].context, "AgentPanel > Editor");
        assert_eq!(
            sections[2].bindings.get("cmd-t").map(String::as_str),
            Some("workspace::NewThread")
        );
        // The fourth section is the control surface (⏎ = go to the head of the attention queue,
        // P3)
        assert_eq!(sections[3].context, "FleetControl");
        assert_eq!(
            sections[3].bindings.get("enter").map(String::as_str),
            Some("workspace::ControlNext")
        );
        // The fifth section is the Explorer (⌘Z = undo file operation, H30; separate from the
        // editor's ⌘Z)
        assert_eq!(sections[4].context, "Explorer");
        assert_eq!(
            sections[4].bindings.get("cmd-z").map(String::as_str),
            Some("workspace::UndoFileOperation")
        );
        // Sections 6–7 are scrolling surfaces (Herd, Settings); section 8 is global (empty context).
        assert_eq!(sections[5].context, "Herd");
        assert_eq!(
            sections[5].bindings.get("pageup").map(String::as_str),
            Some("ui::ScrollPageUp")
        );
        // Editor (first section) vertical scrolling (2026-11-25): PageUp/PageDown, ⌃↑/⌃↓, and
        // ⌃Home/⌃End. home/end still mean line start/end, so document start/end uses the ctrl
        // variants. These dispatch the same ui::Scroll* as other surfaces, so in a plain composer
        // (with no handler) they bubble to the parent surface (e.g. transcript). The non-mac shift
        // (ctrl-alt-home/end) is covered in windows_keymap_tests.
        for (key, action) in [
            ("pageup", "ui::ScrollPageUp"),
            ("pagedown", "ui::ScrollPageDown"),
            ("ctrl-up", "ui::ScrollLineUp"),
            ("ctrl-down", "ui::ScrollLineDown"),
            ("ctrl-home", "ui::ScrollToTop"),
            ("ctrl-end", "ui::ScrollToBottom"),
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
            sections[7].bindings.get("cmd-q").map(String::as_str),
            Some("mycoder::Quit")
        );
        // The terminal comes last (if placed before the global section, ⌘F etc. would lose to the
        // global bindings)
        assert_eq!(sections[8].context, TERMINAL_CONTEXT);
        assert_eq!(
            sections[8].bindings.get("cmd-f").map(String::as_str),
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
