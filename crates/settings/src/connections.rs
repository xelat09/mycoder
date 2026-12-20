//! Settings › **Connections** (issue #38 H3): endpoints agents use to call model APIs, and the credentials for those contracts.
//!
//! - A connection = a template (GLM Coding Plan, Kimi Code, DeepSeek API, …) + name + format (Anthropic-compatible /
//!   OpenAI-compatible) + base URL. Written to `connections.<id>` in settings.json (**user layer only**)
//! - **Keys go in the OS keychain** (`acp_client::connections::secrets`), never in settings.json.
//!   The only way to enter one is "Paste from clipboard"; the UI never shows the key (only its last 4 characters and length).
//! - Choose a connection per agent (`agent_connections.<agent id>`). Only agents that know how to receive one
//!   (Claude Code, OpenCode, DeepSeek Harness) are listed; unsupported connections are omitted with a reason.
//! - The UI states that connections are **not passed to remote agents (those started over SSH)**, so keys never leave the local machine.
//!
//! Takes effect from the next session started (running threads are unaffected, same as switching accounts).
//! Keychain reads and writes can block on a permission dialog, so they are always done on a background thread.

use super::*;
use acp_client::connections::{self as conn, Harness, Preset, Protocol, Refusal};
use gpui::Focusable as _;

/// Whether each connection has a key (read in the background by [`SettingsView::refresh_connection_keys`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyState {
    Present,
    Missing,
    /// The keychain is not yet supported on this OS (Linux).
    Unavailable,
    /// Could not be retrieved (with the keychain's reason).
    Failed(SharedString),
}

/// Dialog for adding / editing a connection. Holds a key, so it does not derive `Debug`.
pub(crate) struct ConnectionEditor {
    /// The id of the connection being edited (`None` = adding a new one).
    pub(crate) editing: Option<String>,
    /// The template id (cannot be changed while editing).
    pub(crate) preset: String,
    pub(crate) protocol: Protocol,
    pub(crate) name: Entity<EditorView>,
    pub(crate) base_url: Entity<EditorView>,
    /// The pasted key (never shown in the UI). `None` = nothing pasted (keep the current key when editing).
    pub(crate) pasted_key: Option<String>,
    /// Currently writing to the keychain (prevents repeated clicks).
    pub(crate) saving: bool,
    pub(crate) error: Option<SharedString>,
}

/// The connection name shown in lists and notices (`name` → template name (the two generic ones are i18n) → id).
pub fn connection_name(id: &str, setting: &ConnectionSetting) -> String {
    setting
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| conn::preset(&setting.preset).map(preset_label))
        .unwrap_or_else(|| id.to_string())
}

/// Agents that can receive a connection (in list order, built-ins first). Agents that do not know how are excluded.
pub fn connection_harnesses(
    catalog: &acp_client::AgentCatalog,
) -> Vec<(acp_client::Agent, Harness)> {
    catalog
        .agents()
        .into_iter()
        .filter_map(|agent| Harness::of(&agent).map(|harness| (agent, harness)))
        .collect()
}

/// The reason a connection cannot be passed (shared between the Settings surface and the transcript text when startup is blocked).
pub fn refusal_text(refusal: Refusal) -> String {
    match refusal {
        Refusal::Protocol { needed } => i18n::t!(
            "settings.connection_refusal_protocol",
            "protocol" => protocol_label(needed)
        ),
        Refusal::OnlyDeepSeek => i18n::t!("settings.connection_refusal_only_deepseek"),
        Refusal::NotAnOpenCodeProvider => i18n::t!("settings.connection_refusal_opencode"),
        Refusal::CustomUrlForOpenCode => i18n::t!("settings.connection_refusal_opencode_url"),
        Refusal::MissingKey => i18n::t!("settings.connection_refusal_missing_key"),
    }
}

/// The name of a format (Anthropic-compatible / OpenAI-compatible).
fn protocol_label(protocol: Protocol) -> String {
    match protocol {
        Protocol::Anthropic => i18n::t!("settings.connection_protocol_anthropic"),
        Protocol::OpenAi => i18n::t!("settings.connection_protocol_openai"),
    }
}

/// The name of a template (a product name; the two generic ones are i18n).
fn preset_label(preset: &Preset) -> String {
    match preset.name {
        Some(name) => name.to_string(),
        None if preset.id == conn::OPENAI_COMPATIBLE => {
            i18n::t!("settings.connection_preset_openai_compatible")
        }
        None => i18n::t!("settings.connection_preset_anthropic_compatible"),
    }
}

/// How a key is displayed (only its last 4 characters and length).
fn masked_key(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    i18n::t!(
        "settings.connection_key_pasted",
        "tail" => tail,
        "length" => key.chars().count()
    )
}

/// The id for a new connection (the template id, with `-2`, `-3`, … if it collides).
fn next_connection_id(preset: &str, settings: &Settings) -> String {
    std::iter::once(preset.to_string())
        .chain((2..).map(|number| format!("{preset}-{number}")))
        .find(|id| !settings.connections.contains_key(id))
        .unwrap_or_else(|| preset.to_string())
}

mod page;

mod editor;

#[cfg(test)]
mod tests;
