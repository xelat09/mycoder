//! mycoder workspace shell.
//!
//! The public surface stays at the crate root while the implementation is split into
//! feature-owned modules. Keeping this facade small lets callers remain stable during
//! the architecture refactor.
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types; single_range_in_vec_init: the edit APIs take a slice of ranges, so one-element slices are the intended shape; too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(
    clippy::type_complexity,
    clippy::single_range_in_vec_init,
    clippy::too_many_arguments
)]

mod persistence;
mod workspace;

pub mod crash;
pub mod logging;
pub mod shell_env;
pub mod updater;

pub use crash::install_panic_hook;
pub use logging::redirect_output_for_gui_launch;
pub use persistence::{
    decode_window_session, install_window_close_hook, mark_quitting, new_window_session_id,
    open_default_storage, RestoredTabs, SavedProject, WindowPersistence,
};
pub use project::ProjectSource;
pub use shell_env::inherit_login_shell_path;
pub use workspace::*;
