//! Settings › **Connections** (issue #38 H3): endpoints agents use to call model APIs.
//!
//! - A connection = a template (GLM Coding Plan, Kimi Code, DeepSeek API, …) + name + format (Anthropic-compatible /
//!   OpenAI-compatible) + base URL. Written to `connections.<id>` in settings.json (**user layer only**)
//! - **No keys are stored here** (or anywhere in mycoder): an agent CLI that needs one uses its own environment/login.
//! - Choose a connection per agent (`agent_connections.<agent id>`). Only agents that know how to receive one
//!   (Claude Code, OpenCode, DeepSeek Harness) are listed; unsupported connections are omitted with a reason.
//! - The UI states that connections are **not passed to remote agents (those started over SSH)**.
//!
//! Takes effect from the next session started (running threads are unaffected, same as switching accounts).

use super::*;
use acp_client::connections::{self as conn, Harness, Preset, Protocol, Refusal};
use gpui::{Div, Focusable as _, Role, Stateful, Toggled};

/// Dialog for adding / editing a connection.
pub(crate) struct ConnectionEditor {
    /// The id of the connection being edited (`None` = adding a new one).
    pub(crate) editing: Option<String>,
    /// The template id (cannot be changed while editing).
    pub(crate) preset: String,
    pub(crate) protocol: Protocol,
    pub(crate) name: Entity<EditorView>,
    pub(crate) base_url: Entity<EditorView>,
    pub(crate) error: Option<SharedString>,
}

impl SettingsView {
    /// Choice chip shared by the connections page and its editor (selected = bg3 + fg0, no
    /// identity color, UI-SPEC §1.3).
    pub(crate) fn choice_chip(
        &self,
        id: (&'static str, usize),
        label: String,
        chosen: bool,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_toggled(if chosen {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex_none()
            .px(px(9.))
            .h(px(24.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .text_size(px(11.5))
            .cursor_pointer()
            .when(chosen, |chip| chip.bg(theme.bg3).text_color(theme.fg0))
            .when(!chosen, |chip| {
                chip.border_1()
                    .border_color(theme.border)
                    .text_color(theme.fg1)
                    .hover(|style| style.text_color(theme.fg0))
            })
            .child(SharedString::from(label))
    }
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
