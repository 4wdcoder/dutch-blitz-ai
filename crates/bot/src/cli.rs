//! Shared command-line arguments for both bot binaries.

use clap::Parser;
use uuid::Uuid;

/// Logging verbosity for bot output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Verbosity {
    /// Only the combined action/server line.
    Quiet,
    /// Dutch content, the bot's own state, and the combined action/server line.
    Normal,
    /// Full before/after boards with separate action and server lines.
    Debug,
}

/// Common arguments shared by every bot binary.
#[derive(Debug, Parser)]
pub struct Cli {
    /// Base URL of the Dutch Blitz server.
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    pub server: String,

    /// Display name used when joining.
    #[arg(long)]
    pub name: String,

    /// Optional client-generated idempotency key for the lobby join.
    #[arg(long)]
    pub join_id: Option<String>,

    /// Polling interval in milliseconds.
    #[arg(long, default_value_t = 250)]
    pub poll_ms: u64,

    /// Logging verbosity: quiet, normal (default), or debug.
    #[arg(long, value_enum, default_value_t = Verbosity::Normal)]
    pub verbosity: Verbosity,

    /// Actions per minute; 0 means as fast as possible.
    #[arg(long, default_value_t = 30)]
    pub apm: u32,

    /// Jitter applied to each action gap, as a percentage.
    #[arg(long, default_value_t = 50)]
    pub jitter_pct: u32,

    /// Seed for deterministic jitter (tests and reproducibility).
    #[arg(long)]
    pub seed: Option<u64>,

    /// Stop after this many completed rounds; 0 (default) plays until the game finishes.
    #[arg(long, default_value_t = 0)]
    pub rounds: u32,
}

impl Cli {
    /// Returns the join id, generating one when the caller did not supply it.
    pub fn resolved_join_id(&self) -> String {
        self.join_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_name() {
        let result = Cli::try_parse_from(["dutch-blitz-bot"]);
        assert!(result.is_err());
    }

    #[test]
    fn parses_shared_flags() {
        let cli = Cli::try_parse_from([
            "dutch-blitz-bot",
            "--server",
            "http://127.0.0.1:9090",
            "--name",
            "Alice",
            "--join-id",
            "key-1",
            "--poll-ms",
            "100",
        ])
        .expect("valid invocation");
        assert_eq!(cli.server, "http://127.0.0.1:9090");
        assert_eq!(cli.name, "Alice");
        assert_eq!(cli.join_id.as_deref(), Some("key-1"));
        assert_eq!(cli.resolved_join_id(), "key-1");
        assert_eq!(cli.poll_ms, 100);
        assert_eq!(cli.rounds, 0);
        assert_eq!(cli.verbosity, Verbosity::Normal);
    }

    #[test]
    fn verbosity_flag_parses() {
        let cli = Cli::try_parse_from(["dutch-blitz-bot", "--name", "Bob", "--verbosity", "quiet"])
            .expect("valid");
        assert_eq!(cli.verbosity, Verbosity::Quiet);

        let cli = Cli::try_parse_from(["dutch-blitz-bot", "--name", "Bob", "--verbosity", "debug"])
            .expect("valid");
        assert_eq!(cli.verbosity, Verbosity::Debug);
    }

    #[test]
    fn rounds_flag_parses() {
        let cli = Cli::try_parse_from(["dutch-blitz-bot", "--name", "Bob", "--rounds", "3"])
            .expect("valid");
        assert_eq!(cli.rounds, 3);
    }

    #[test]
    fn generates_join_id_when_missing() {
        let cli = Cli::try_parse_from(["dutch-blitz-bot", "--name", "Bob"]).expect("valid");
        let id = cli.resolved_join_id();
        assert!(!id.is_empty());
        assert!(uuid::Uuid::parse_str(&id).is_ok());
    }
}
