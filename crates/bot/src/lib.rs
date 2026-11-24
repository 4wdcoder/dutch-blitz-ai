//! Shared runtime for the Dutch Blitz bot clients.
//!
//! The simple bot joins the server-configured lobby, runs the start barrier,
//! and plays rounds using the simple sequential policy, submitting actions and
//! polling until the round ends. The template bot exposes a `Policy` hook.

pub mod api;
pub mod bench;
pub mod cli;
pub mod ml1;
pub mod pacing;
pub mod policy;
pub mod render;
pub mod runner;

pub use api::ClientError;
pub use cli::Cli;
pub use runner::run;
