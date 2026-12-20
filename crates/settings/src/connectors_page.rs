//! Settings › Connectors: the "Services" list and detail dialog (`mock/settings-connectors.html`).
//!
//! The list comes from what `acp_client::connector` asked Claude Code — **the model is not called**.
//! Permissions are written per tool to `connectors.<key>.tools`. The three levels per category mean "change all tools of that category"
//! as a bulk operation; there is no separate per-category setting (newly added tools don't pass silently — they become "Ask").

use crate::*;
use acp_client::connector::{Connector, ConnectorState, ConnectorTool, ToolAccess};
use settings_core::{connector_key, ConnectorSetting, ConnectorToolLevel};

/// Entry point for claude.ai connector settings.
const CLAUDE_CONNECTORS_URL: &str = "https://claude.ai/settings/connectors";

fn service_key(connector: &Connector) -> String {
    connector
        .codex_app_id
        .as_ref()
        .map(|id| format!("codex_app:{id}"))
        .unwrap_or_else(|| connector_key(&connector.name))
}

const LEVELS: [ConnectorToolLevel; 3] = [
    ConnectorToolLevel::Allow,
    ConnectorToolLevel::Ask,
    ConnectorToolLevel::Block,
];

/// State of the connector list.
#[derive(Default)]
pub(crate) struct ConnectorsState {
    pub(crate) services: Vec<Connector>,
    pub(crate) checking: bool,
    /// Whether we've started checking at least once (don't launch `claude` every time the page opens).
    pub(crate) requested: bool,
    pub(crate) failed: bool,
    /// Connector shown in the open dialog (`Connector::name`).
    pub(crate) detail: Option<String>,
    /// Tool category being shown in the dialog.
    pub(crate) expanded: Option<ToolAccess>,
}

/// Logo (Simple Icons, CC0) and brand color. Services without one use a generic server icon.
fn service_logo(connector: &Connector) -> (&'static str, Option<u32>) {
    match connector.display_name() {
        "Gmail" => ("icons/brand-gmail.svg", Some(0xEA_43_35)),
        "Google Calendar" => ("icons/brand-googlecalendar.svg", Some(0x42_85_F4)),
        "Google Drive" => ("icons/brand-googledrive.svg", Some(0x42_85_F4)),
        "Supabase" => ("icons/brand-supabase.svg", Some(0x3F_CF_8E)),
        "Figma" => ("icons/brand-figma.svg", Some(0xF2_4E_1E)),
        "Stripe" => ("icons/brand-stripe.svg", Some(0x63_5B_FF)),
        "Draw io MCP" => ("icons/brand-drawio.svg", Some(0xF0_87_05)),
        "Claude Docs" => ("icons/brand-claude.svg", Some(CLAUDE_BRAND)),
        _ => ("icons/server.svg", None),
    }
}

const CLAUDE_BRAND: u32 = 0xD9_77_57;

fn access_label(access: ToolAccess) -> (String, String) {
    match access {
        ToolAccess::Read => (
            i18n::t!("settings.connectors_access_read"),
            i18n::t!("settings.connectors_access_read_sub"),
        ),
        ToolAccess::Write => (
            i18n::t!("settings.connectors_access_write"),
            i18n::t!("settings.connectors_access_write_sub"),
        ),
        ToolAccess::Delete => (
            i18n::t!("settings.connectors_access_delete"),
            i18n::t!("settings.connectors_access_delete_sub"),
        ),
        ToolAccess::Send => (
            i18n::t!("settings.connectors_access_send"),
            i18n::t!("settings.connectors_access_send_sub"),
        ),
    }
}

fn level_label(level: ConnectorToolLevel) -> String {
    match level {
        ConnectorToolLevel::Allow => i18n::t!("settings.connectors_level_allow"),
        ConnectorToolLevel::Ask => i18n::t!("settings.connectors_level_ask"),
        ConnectorToolLevel::Block => i18n::t!("settings.connectors_level_block"),
    }
}

/// Current permission for a tool. If unset, it's "Ask".
fn tool_level(setting: Option<&ConnectorSetting>, tool: &str) -> ConnectorToolLevel {
    setting
        .and_then(|setting| setting.tools.get(tool).copied())
        .unwrap_or_default()
}

/// Permission for the whole category. `None` if tools differ (renders with no level selected).
fn group_level(
    setting: Option<&ConnectorSetting>,
    tools: &[&ConnectorTool],
) -> Option<ConnectorToolLevel> {
    let first = tool_level(setting, &tools.first()?.name);
    tools
        .iter()
        .all(|tool| tool_level(setting, &tool.name) == first)
        .then_some(first)
}

mod services;

mod detail;

mod mcp;

#[cfg(test)]
mod tests;
