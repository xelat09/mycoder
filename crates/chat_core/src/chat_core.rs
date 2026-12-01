//! chat_core — **UI-independent logic for Chat mode** (the design reference is `docs/CHAT.md`).
//!
//! Chat does not have a new chat engine. The UI is `agent_panel`, and display uses the existing
//! editor area and preview; only the following four things are Chat-specific. They are gathered here:
//!
//! - [`preset`] — how to create a session (prompt, tools, settings inheritance), packed into the
//!   `acp_client` container
//! - [`folder`] — names and lifetimes of chat folders (documents folder `mycoder/<date first sentence>/`)
//! - [`policy`] — turns "passing a file = telling the agent it may touch it" into permission-request decisions
//! - [`date`]   — the local date used in folder names and prompts
//!
//! All of these are pure functions (plus minimal IO) and know nothing about GPUI or the settings
//! schema. The caller is `agent_panel`.

pub mod date;
pub mod folder;
pub mod policy;
pub mod preset;

/// Storage scope for threads (the `threads.project` column). A fixed value that cannot collide
/// with a project's TaskSpace id.
pub const STORAGE_SCOPE: &str = "mycoder:chat";
