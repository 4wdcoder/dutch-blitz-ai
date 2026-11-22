//! Shared runtime for the Dutch Blitz bot clients.
//!
//! The bots never submit gameplay actions in this ticket; later tickets fill in
//! the policy and pacing modules. This crate only joins the server-configured
//! lobby, runs the start barrier, and polls until the round ends.

pub mod api;
pub mod cli;
pub mod render;
pub mod runner;

pub use api::ClientError;
pub use cli::Cli;
pub use runner::run;
