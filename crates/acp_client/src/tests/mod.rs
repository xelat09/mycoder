//! Tests for the acp_client connection layer, grouped by area.
//!
//! Ignored tests are opt-in by default:
//! - `tests::turn::connect_times_out_on_silent_hang` is network-free (spawns `sleep`) and runs in CI:
//!   `cargo test -p acp_client --lib tests::turn::connect_times_out_on_silent_hang -- --ignored --exact`
//! - `live_*` launch a real agent CLI (claude-agent-acp) and may make billed model calls:
//!   `cargo test -p acp_client --lib live_ -- --ignored --nocapture`

use super::*;

mod support;

mod agents;
mod connection;
mod connectors;
mod elicitation;
mod launch;
mod prompt;
mod resume;
mod session;
mod steering;
mod turn;
mod updates;

use serde_json::json;
use support::*;
