//! claude.ai connector state from the SDK `system/init` message.

use super::*;

/// Connection status of claude.ai's connectors (`claude.ai Gmail` etc.). The name remains the same as in Claude Code.
///
/// Claude Code retrieves the list of connectors immediately after startup, and if it fails to retrieve it (communication failure), during that process,
/// Do not retake. If there is no item in the list or all have failed, it means that it cannot be used in this process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorReport {
    pub connected: Vec<String>,
    /// Still connecting (`ToolSearch` waits for connection, so it's not unusable).
    pub pending: Vec<String>,
    /// Could not connect (`failed`).
    pub failed: Vec<String>,
    /// You need to log in again (`needs-auth`). Even if I wake it up again, it won't fix it.
    pub needs_auth: Vec<String>,
}

impl ConnectorReport {
    /// Not one can be used in this process (not listed/all failed). It does not include information that is connected or requires login.
    pub fn none_usable(&self) -> bool {
        self.connected.is_empty() && self.pending.is_empty() && self.needs_auth.is_empty()
    }

    /// At least one in the list (this account has a connector).
    pub(crate) fn any_listed(&self) -> bool {
        !(self.connected.is_empty()
            && self.pending.is_empty()
            && self.failed.is_empty()
            && self.needs_auth.is_empty())
    }
}

/// Number of times (per instruction) to restart if the connector is unavailable.
pub(crate) const CONNECTOR_RESTARTS: usize = 2;

/// The time between waking up and sending the first instruction (only for sessions that watch the connector).
///
/// Claude Code retrieves the list of connectors after startup, so if you send it immediately after waking up, during that instruction
/// I can't see any (actual measurement 2026-11-09: 0 items in 0.7 seconds, some in 1.5 seconds, all in 3 seconds). Wake up again
/// Wait longer the second time — There are environments where the first communication after being left unattended is bounced for several seconds ECONNREFUSED.
/// (about 8 seconds on my Mac), but if I go to pick it up during that time, I'll miss it again.
pub(crate) fn connector_grace(restarts: usize) -> std::time::Duration {
    #[cfg(test)]
    if CONNECTORS_EXPECTED_FOR_TEST.get().is_some() {
        return std::time::Duration::ZERO;
    }
    std::time::Duration::from_secs(if restarts >= 2 { 8 } else { 3 })
}

#[cfg(test)]
thread_local! {
    /// For testing: Instead of the marked file (do not touch the user's data folder). No waiting time while standing.
    pub(crate) static CONNECTORS_EXPECTED_FOR_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// The "This account has a connector" sign. When the list is empty, check if you missed it or if it really doesn't exist.
/// Identify (don't restart the session of the missing person every time). Even if I wake it up again, if it's still empty, I'll erase it.
pub(crate) fn connectors_seen_marker() -> Option<std::path::PathBuf> {
    paths::data_dir().map(|dir| dir.join("claude-connectors-seen"))
}

pub(crate) fn connectors_expected() -> bool {
    #[cfg(test)]
    if let Some(expected) = CONNECTORS_EXPECTED_FOR_TEST.get() {
        return expected;
    }
    connectors_seen_marker().is_some_and(|marker| marker.exists())
}

pub(crate) fn remember_connectors(seen: bool) {
    #[cfg(test)]
    if CONNECTORS_EXPECTED_FOR_TEST.get().is_some() {
        CONNECTORS_EXPECTED_FOR_TEST.set(Some(seen));
        return;
    }
    let Some(marker) = connectors_seen_marker() else {
        return;
    };
    let result = if seen {
        if marker.exists() {
            return;
        }
        marker
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&marker, b""))
    } else {
        match std::fs::remove_file(&marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if let Err(error) = result {
        eprintln!(
            "Unable to update connector mark ({}): {error}",
            marker.display()
        );
    }
}

/// Look at the list at the beginning of the turn and decide whether to wake up again.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConnectorVerdict {
    Fine,
    Restart,
    GiveUp,
}

pub(crate) fn judge_connectors(
    report: &ConnectorReport,
    expected: bool,
    restarts: usize,
) -> ConnectorVerdict {
    if !report.none_usable() || !expected {
        ConnectorVerdict::Fine
    } else if restarts < CONNECTOR_RESTARTS {
        ConnectorVerdict::Restart
    } else {
        ConnectorVerdict::GiveUp
    }
}

/// Notification (`emitRawSDKMessages`) where claude-agent-acp relays SDK's message as is.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, acp::JsonRpcNotification)]
#[notification(method = "_claude/sdkMessage")]
pub(crate) struct ClaudeSdkMessage {
    #[serde(rename = "sessionId")]
    session_id: String,
    pub(crate) message: serde_json::Value,
}

/// Extract the state of claude.ai's connector from `system/init` of SDK. `None` if not init.
pub(crate) fn connector_report(message: &serde_json::Value) -> Option<ConnectorReport> {
    let field = |key: &str| message.get(key).and_then(serde_json::Value::as_str);
    if field("type") != Some("system") || field("subtype") != Some("init") {
        return None;
    }
    let mut report = ConnectorReport::default();
    let servers = message
        .get("mcp_servers")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    for server in servers {
        let Some(name) = server.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !name.starts_with("claude.ai ") {
            continue;
        }
        let bucket = match server.get("status").and_then(serde_json::Value::as_str) {
            Some("connected") => &mut report.connected,
            Some("pending") => &mut report.pending,
            Some("needs-auth") => &mut report.needs_auth,
            // Connectors turned off by the user are not counted.
            Some("disabled") => continue,
            _ => &mut report.failed,
        };
        bucket.push(name.to_string());
    }
    Some(report)
}
