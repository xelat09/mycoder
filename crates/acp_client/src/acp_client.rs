//! acp_client — the ACP (Agent Client Protocol) layer between mycoder and agent CLIs.
//!
//! Owns the agent catalog and launch resolution (PATH, npm, registry, binary deployment), the
//! resident session and turn loop, connection routing, MCP server resolution, login, history
//! replay, and usage mapping. It is UI-independent: the UI (agent_panel) drives it over channels
//! and renders the [`AgentEvent`]s it emits.
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

pub mod codex_limits;
pub mod connections;
pub mod connector;
pub mod custom;
pub mod deploy;
pub mod history;
mod install;
pub mod mcp;
pub mod preset;
pub mod readiness;
pub mod registry;
pub mod setup;
pub mod usage;

mod agents;
mod connectors;
mod launch;
mod login;
mod permissions;
mod protocol;
mod secrets;
mod session;
mod steering;

use acp::schema::ProtocolVersion;
use acp::v1::schema as v1;
use acp::v1::SessionMessage;
use agent_client_protocol as acp;
use anyhow::{Context as _, Result};
use futures::channel::mpsc;
use futures::{FutureExt, StreamExt};
use host::{CommandSpec, Host, LocalHost};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

pub use custom::{
    Agent, AgentCatalog, CustomAgent, CustomAgentSpec, CustomLaunch, DeployOutcome, LaunchError,
    LaunchPlan,
};

pub use agents::*;
pub use connectors::*;
pub use launch::*;
pub(crate) use login::*;
pub use permissions::*;
pub use protocol::*;
pub use session::*;
pub(crate) use steering::*;

#[cfg(test)]
mod tests;
