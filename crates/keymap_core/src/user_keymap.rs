//! Pure logic for key assignment screen (O27/D23/H09). Default keymap and user's keymap.json
//! Make the stacked "currently effective assignments" into a line for each action. When you change or restore the assignment on the screen,
//! Rewrite only the user's keymap (column [`KeymapSection`]) (do not touch the default).
//!
//! The stacking is the same as gpui: the same key in the same context wins the user, [`NO_ACTION`] removes the key.
//! Contexts are bundled by **string matching** (does not resolve the inclusion of predicates).

use crate::{KeymapSection, NO_ACTION};
use std::collections::BTreeMap;

/// Change one key of gpui to be written as keymap. Modifier keys are in the following order: `cmd` → `ctrl` → `alt` → `shift` → `fn`
/// (`cmd-shift-p`, much the same as the default keymap). Platform modifier keys (⌘ for mac, Win for Windows,
/// Super of Linux) is written as `cmd` (any gpui is read).
pub fn keystroke_text(keystroke: &gpui::Keystroke) -> String {
    let modifiers = &keystroke.modifiers;
    let mut text = String::new();
    for (on, name) in [
        (modifiers.platform, "cmd-"),
        (modifiers.control, "ctrl-"),
        (modifiers.alt, "alt-"),
        (modifiers.shift, "shift-"),
        (modifiers.function, "fn-"),
    ] {
        if on {
            text.push_str(name);
        }
    }
    text.push_str(&keystroke.key);
    text
}

/// Match the way the keys are written (`shift-alt-up` and `alt-shift-up` are the same key and are used when comparing).
/// If gpui cannot be read, leave it as is (it just doesn't match).
pub fn canonical(keystrokes: &str) -> String {
    keystrokes
        .split_whitespace()
        .map(
            |chord| match gpui::Keystroke::parse_with_os(chord, gpui::OperatingSystem::Linux) {
                Ok(keystroke) => keystroke_text(&keystroke),
                Err(_) => chord.to_string(),
            },
        )
        .collect::<Vec<_>>()
        .join(" ")
}

/// Keys that are currently active for one action in one context (one line on the screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionBinding {
    /// Context predicate (`""` = gamut).
    pub context: String,
    /// Action name (for example, `workspace::FileFinder`).
    pub action: String,
    /// Keys that are currently active (default keys that have not been removed by the user and keys that have been added by the user/key order).
    /// Empty = no assignments (default action removed by user).
    pub keys: Vec<String>,
    /// User keymap has changed (added/removed) this line. The screen will display "Return".
    pub customized: bool,
}

fn section<'a>(sections: &'a [KeymapSection], context: &str) -> Option<&'a KeymapSection> {
    sections.iter().find(|section| section.context == context)
}

/// The key assigned to `action` with the default `context` (the format remains the default).
fn default_keys(defaults: &[KeymapSection], context: &str, action: &str) -> Vec<String> {
    section(defaults, context)
        .into_iter()
        .flat_map(|section| section.bindings.iter())
        .filter(|(_, bound)| bound.as_str() == action)
        .map(|(key, _)| key.clone())
        .collect()
}

/// Does `keys` have the same key as `key` (it doesn't matter how it's written)?
fn contains_key(keys: &[String], key: &str) -> bool {
    let key = canonical(key);
    keys.iter().any(|own| canonical(own) == key)
}

/// Overlap the default and user keymap to make a line for each action. Sort by default section order (user-only)
/// If there is no context, then), and in the section, the action name is ordered. [`NO_ACTION`] is not a line.
pub fn effective_bindings(
    defaults: &[KeymapSection],
    user: &[KeymapSection],
) -> Vec<ActionBinding> {
    let mut contexts: Vec<&str> = Vec::new();
    for section in defaults.iter().chain(user) {
        if !contexts.contains(&section.context.as_str()) {
            contexts.push(section.context.as_str());
        }
    }
    let mut rows = Vec::new();
    for context in contexts {
        let base = section(defaults, context);
        let overlay = section(user, context);
        // If the key is the same (it doesn't matter how it's written), the user wins. value = (show style, action).
        let mut merged: BTreeMap<String, (&str, &str)> = BTreeMap::new();
        for (key, action) in base
            .into_iter()
            .chain(overlay)
            .flat_map(|section| &section.bindings)
        {
            merged.insert(canonical(key), (key.as_str(), action.as_str()));
        }
        // Action → Key. Items that are by default but are completely removed by the user are also left in the row (so that they can be reassigned).
        let mut actions: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for action in base
            .into_iter()
            .flat_map(|section| section.bindings.values())
        {
            if action != NO_ACTION {
                actions.entry(action).or_default();
            }
        }
        for (key, action) in merged.into_values() {
            if action != NO_ACTION {
                actions.entry(action).or_default().push(key.to_string());
            }
        }
        for (action, keys) in actions {
            let own_defaults = default_keys(defaults, context, action);
            let customized = overlay.is_some_and(|overlay| {
                overlay
                    .bindings
                    .iter()
                    .any(|(key, bound)| bound == action || contains_key(&own_defaults, key))
            });
            rows.push(ActionBinding {
                context: context.to_string(),
                action: action.to_string(),
                keys,
                customized,
            });
        }
    }
    rows
}

/// User's `context` section (if it doesn't exist, create it at the end).
fn user_section<'a>(user: &'a mut Vec<KeymapSection>, context: &str) -> &'a mut KeymapSection {
    let position = match user.iter().position(|section| section.context == context) {
        Some(position) => position,
        None => {
            user.push(KeymapSection {
                context: context.to_string(),
                bindings: BTreeMap::new(),
            });
            user.len() - 1
        }
    };
    &mut user[position]
}

/// Drop empty sections (do not leave `{ "context": "Editor", "bindings": {} }`).
fn drop_empty_sections(user: &mut Vec<KeymapSection>) {
    user.retain(|section| !section.bindings.is_empty());
}

/// Make `action` of `context` into one `keystroke`. The key for this action that the user added before is deleted,
/// Remove the default key with [`NO_ACTION`] (keys that have been reassigned to another action remain as they are).
/// If `keystroke` is a key for another action by default, it will be removed from that action (the screen checks first).
pub fn rebind(
    user: &mut Vec<KeymapSection>,
    defaults: &[KeymapSection],
    context: &str,
    action: &str,
    keystroke: &str,
) {
    let own_defaults = default_keys(defaults, context, action);
    let wanted = canonical(keystroke);
    let section = user_section(user, context);
    // Delete the key added before this action and lines with different ways of writing the same key (do not create two lines for one key).
    section
        .bindings
        .retain(|key, bound| bound != action && canonical(key) != wanted);
    for key in own_defaults {
        let own = canonical(&key);
        let already = section
            .bindings
            .keys()
            .any(|existing| canonical(existing) == own);
        if own != wanted && !already {
            section.bindings.insert(key, NO_ACTION.to_string());
        }
    }
    section
        .bindings
        .insert(keystroke.to_string(), action.to_string());
    drop_empty_sections(user);
}

/// Restore `action` of `context` to default: Delete the key of this action added by the user and
/// Restore the key (or leave it if you have reassigned the key to another action).
pub fn reset(
    user: &mut Vec<KeymapSection>,
    defaults: &[KeymapSection],
    context: &str,
    action: &str,
) {
    let own_defaults = default_keys(defaults, context, action);
    if let Some(section) = user.iter_mut().find(|section| section.context == context) {
        section.bindings.retain(|key, bound| {
            bound != action && !(bound == NO_ACTION && contains_key(&own_defaults, key))
        });
    }
    drop_empty_sections(user);
}

/// The line currently using `keystroke` (excluding the line `except`). Context doesn't matter (deep context)
/// All assignments hide the shallower ones, so it's worth letting them know).
pub fn conflicts<'a>(
    rows: &'a [ActionBinding],
    keystroke: &str,
    except: (&str, &str),
) -> Vec<&'a ActionBinding> {
    rows.iter()
        .filter(|row| (row.context.as_str(), row.action.as_str()) != except)
        .filter(|row| contains_key(&row.keys, keystroke))
        .collect()
}

/// Read the contents of user keymap.json. Only the sky/blank space is "nothing".
pub fn parse_user(json: &str) -> anyhow::Result<Vec<KeymapSection>> {
    if json.trim().is_empty() {
        return Ok(Vec::new());
    }
    crate::parse(json)
}

/// Make the user's keymap the contents of keymap.json (format and add a line break at the end).
pub fn to_json(user: &[KeymapSection]) -> String {
    let mut json = serde_json::to_string_pretty(user).unwrap_or_else(|_| "[]".to_string());
    json.push('\n');
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections(json: &str) -> Vec<KeymapSection> {
        crate::parse(json).expect("keymap")
    }

    fn defaults() -> Vec<KeymapSection> {
        sections(
            r#"[
              { "context": "", "bindings": { "cmd-p": "workspace::FileFinder", "cmd-o": "workspace::Open" } },
              { "context": "Editor", "bindings": { "cmd-z": "editor::Undo", "ctrl-z": "editor::Undo", "cmd-s": "editor::Save" } }
            ]"#,
        )
    }

    fn row<'a>(rows: &'a [ActionBinding], context: &str, action: &str) -> &'a ActionBinding {
        rows.iter()
            .find(|row| row.context == context && row.action == action)
            .expect("there is a line")
    }

    #[test]
    fn user_bindings_are_laid_over_the_defaults() {
        let defaults = defaults();
        let user = sections(
            r#"[
              { "context": "Editor", "bindings": { "ctrl-z": "zed::NoAction", "cmd-shift-s": "editor::Save" } },
              { "context": "Terminal", "bindings": { "cmd-t": "terminal::NewTab" } }
            ]"#,
        );
        let rows = effective_bindings(&defaults, &user);
        let undo = row(&rows, "Editor", "editor::Undo");
        assert_eq!(
            undo.keys,
            vec!["cmd-z".to_string()],
            "The removed key disappears"
        );
        assert!(undo.customized);
        let save = row(&rows, "Editor", "editor::Save");
        assert_eq!(
            save.keys,
            vec!["cmd-s".to_string(), "cmd-shift-s".to_string()]
        );
        assert!(save.customized);
        assert!(!row(&rows, "", "workspace::FileFinder").customized);
        assert_eq!(
            rows.last().map(|row| row.context.as_str()),
            Some("Terminal"),
            "The context that only the user has is in the back"
        );
        assert!(rows.iter().all(|row| row.action != NO_ACTION));
    }

    #[test]
    fn rebinding_replaces_the_keys_and_reset_brings_them_back() {
        let defaults = defaults();
        let mut user = Vec::new();
        rebind(&mut user, &defaults, "Editor", "editor::Undo", "cmd-u");
        let rows = effective_bindings(&defaults, &user);
        assert_eq!(
            row(&rows, "Editor", "editor::Undo").keys,
            vec!["cmd-u".to_string()]
        );
        // The second time, it replaces (does not increase) the previously added key.
        rebind(&mut user, &defaults, "Editor", "editor::Undo", "cmd-y");
        let rows = effective_bindings(&defaults, &user);
        assert_eq!(
            row(&rows, "Editor", "editor::Undo").keys,
            vec!["cmd-y".to_string()]
        );
        // If you reselect a default key, the default key will not be removed.
        rebind(&mut user, &defaults, "Editor", "editor::Undo", "cmd-z");
        let rows = effective_bindings(&defaults, &user);
        assert_eq!(
            row(&rows, "Editor", "editor::Undo").keys,
            vec!["cmd-z".to_string()]
        );

        reset(&mut user, &defaults, "Editor", "editor::Undo");
        assert!(
            user.is_empty(),
            "Nothing remains when I put it back: {user:?}"
        );
        let rows = effective_bindings(&defaults, &user);
        let undo = row(&rows, "Editor", "editor::Undo");
        assert_eq!(undo.keys, vec!["cmd-z".to_string(), "ctrl-z".to_string()]);
        assert!(!undo.customized);
    }

    #[test]
    fn a_taken_key_is_reported_and_moves_on_rebind() {
        let defaults = defaults();
        let mut user = Vec::new();
        let rows = effective_bindings(&defaults, &user);
        let taken = conflicts(&rows, "cmd-p", ("Editor", "editor::Save"));
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].action, "workspace::FileFinder");
        assert!(conflicts(&rows, "cmd-p", ("", "workspace::FileFinder")).is_empty());

        // If you take the key of another action in the same context, you will be removed from that.
        rebind(&mut user, &defaults, "", "workspace::Open", "cmd-p");
        let rows = effective_bindings(&defaults, &user);
        assert_eq!(
            row(&rows, "", "workspace::Open").keys,
            vec!["cmd-p".to_string()]
        );
        assert!(row(&rows, "", "workspace::FileFinder").keys.is_empty());
        // Returning Open returns cmd-o, and cmd-p returns FileFinder.
        reset(&mut user, &defaults, "", "workspace::Open");
        let rows = effective_bindings(&defaults, &user);
        assert_eq!(
            row(&rows, "", "workspace::FileFinder").keys,
            vec!["cmd-p".to_string()]
        );
        assert_eq!(
            row(&rows, "", "workspace::Open").keys,
            vec!["cmd-o".to_string()]
        );
    }

    /// The keys are the same, except the order of the modifier keys is different (default `shift-alt-up` and user's `alt-shift-up`).
    #[test]
    fn spellings_of_the_same_key_are_the_same_key() {
        assert_eq!(canonical("shift-alt-up"), canonical("alt-shift-up"));
        assert_eq!(canonical("shift-cmd-p"), "cmd-shift-p");
        assert_eq!(canonical("cmd-k cmd-s"), "cmd-k cmd-s");
        let defaults = sections(
            r#"[{ "context": "Editor", "bindings": { "shift-alt-up": "editor::DuplicateLineUp" } }]"#,
        );
        let user = sections(
            r#"[{ "context": "Editor", "bindings": { "alt-shift-up": "editor::MoveLineUp" } }]"#,
        );
        let rows = effective_bindings(&defaults, &user);
        assert!(row(&rows, "Editor", "editor::DuplicateLineUp")
            .keys
            .is_empty());
        assert_eq!(
            row(&rows, "Editor", "editor::MoveLineUp").keys,
            vec!["alt-shift-up".to_string()]
        );
        assert_eq!(
            conflicts(&rows, "shift-alt-up", ("Editor", "other")).len(),
            1,
            "It's true even if written differently"
        );
        let mut user = user;
        rebind(
            &mut user,
            &defaults,
            "Editor",
            "editor::DuplicateLineUp",
            "shift-alt-up",
        );
        assert_eq!(
            user[0].bindings.len(),
            1,
            "Do not create two rows in the same key: {user:?}"
        );
    }

    #[test]
    fn user_files_round_trip() {
        assert!(parse_user("  \n").expect("sky").is_empty());
        assert!(parse_user("{ broken").is_err());
        let mut user = Vec::new();
        rebind(
            &mut user,
            &defaults(),
            "Editor",
            "editor::Save",
            "cmd-shift-s",
        );
        let json = to_json(&user);
        assert_eq!(parse_user(&json).expect("Can read").len(), 1);
        assert!(json.ends_with('\n'));
    }
}
