//! Git invocation and repository reads for the project crate.

pub(crate) mod blame;
pub(crate) mod branch;
pub(crate) mod command;
pub(crate) mod github;
pub(crate) mod history;
pub(crate) mod ops;
pub(crate) mod status;

pub use blame::*;
pub use branch::*;
pub use command::*;
pub use github::*;
pub use history::*;
pub use ops::*;
pub use status::*;
