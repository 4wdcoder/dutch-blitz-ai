//! HTTP server for Dutch Blitz.

pub mod activity;
pub mod app;
pub mod config;
pub mod error;
pub mod game;
pub mod game_log;
pub mod handlers;
pub mod live;
pub mod registry;
pub mod replay;
pub mod replay_stream;
pub mod sse;
pub mod web;

use clap::Parser;

pub use crate::{
    app::{build_app, AppState},
    config::{ConfigError, ServerConfig},
    error::ApiError,
    game::{
        ActionError, ActionOutcome, ActionRecord, ActivityEvent, GameSlot, JoinError, StartError,
        StartOutcome,
    },
    game_log::GameLogger,
    registry::{GameRegistry, StoredGame},
    replay::{GameListing, ReplayCatalog, ReplayData, ReplayFrame, RunListing},
};

/// Command-line interface for the server.
#[derive(Debug, Parser)]
#[command(name = "dutch-blitz-server", version, about)]
pub struct Cli {
    /// Address to bind the HTTP listener to.
    #[arg(long, env = "DBZ_BIND", default_value = "127.0.0.1:8080")]
    pub bind: std::net::SocketAddr,

    /// Directory for replay-format game logs. Omit to disable game
    /// logging (the default: nothing is written).
    #[arg(long, env = "DBZ_LOG_DIR")]
    pub log_dir: Option<std::path::PathBuf>,

    /// Default RNG seed used when a create request omits one.
    #[arg(long, env = "DBZ_SEED")]
    pub seed: Option<u64>,

    /// Start barrier timeout in milliseconds.
    #[arg(long, env = "DBZ_START_TIMEOUT_MS", default_value_t = 30_000)]
    pub start_timeout_ms: u64,

    /// Grace period before stall rotation in milliseconds.
    ///
    /// The grace must exceed the slowest expected move-plus-pacing latency
    /// of the deployment: at ~30 APM a paced bot moves every ~2 seconds and
    /// a deliberating human can take tens of seconds, so the 30s default is
    /// human-safe. Shorter values (e.g. 1000ms) suit headless collectors
    /// that opt into fast stall recovery explicitly.
    #[arg(long, env = "DBZ_STALL_GRACE_MS", default_value_t = 30_000)]
    pub stall_grace_ms: u64,

    /// Number of players in the server-configured lobby.
    #[arg(long, env = "DBZ_PLAYERS", default_value_t = 4)]
    pub players: u8,

    /// Root directory containing collector replay runs. Defaults to the
    /// `--log-dir` when logging is enabled, otherwise `data/raw`. Setting
    /// both to different directories warns at startup: logged games then
    /// do not appear in replay.
    #[arg(long, env = "DBZ_REPLAY_ROOT")]
    pub replay_root: Option<std::path::PathBuf>,

    /// Who refills an emptied Post Pile from the Blitz top: the player
    /// (`manual`, the default) or the server automatically (`automatic`,
    /// the legacy rule opt-out).
    #[arg(long, env = "DBZ_POST_REFILL", value_enum, default_value_t = PostRefillArg::Manual)]
    pub post_refill: PostRefillArg,
}

/// CLI spelling of the core Post refill mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PostRefillArg {
    /// The player fills empty Post Piles from their Blitz top.
    Manual,
    /// The server refills emptied Post Piles immediately.
    Automatic,
}

impl From<PostRefillArg> for dutch_blitz_core::PostRefill {
    fn from(value: PostRefillArg) -> Self {
        match value {
            PostRefillArg::Manual => Self::Manual,
            PostRefillArg::Automatic => Self::Automatic,
        }
    }
}

impl TryFrom<Cli> for ServerConfig {
    type Error = ConfigError;

    fn try_from(cli: Cli) -> Result<Self, Self::Error> {
        let (replay_root, warning) =
            crate::config::resolve_replay_root(cli.log_dir.as_deref(), cli.replay_root.clone());
        if let Some(warning) = warning {
            // Console warning before tracing is initialized in `main`.
            eprintln!("{warning}");
        }
        ServerConfig::from_parts(
            cli.bind,
            cli.log_dir,
            cli.seed,
            cli.start_timeout_ms,
            cli.stall_grace_ms,
            cli.players,
        )
        .map(|config| {
            config
                .with_replay_root(replay_root)
                .with_post_refill(cli.post_refill.into())
        })
    }
}

/// Parses command-line arguments and environment variables into server config.
///
/// # Errors
///
/// Returns [`ConfigError::ZeroDuration`] when a timeout is zero, or
/// [`ConfigError::CommandLine`] when argument parsing fails.
pub fn config_from_args(
    args: impl IntoIterator<Item = String>,
) -> Result<ServerConfig, ConfigError> {
    let cli = Cli::try_parse_from(args).map_err(|error| ConfigError::CommandLine {
        message: error.to_string(),
    })?;
    ServerConfig::try_from(cli)
}
