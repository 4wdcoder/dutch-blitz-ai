//! Server runtime configuration.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use dutch_blitz_core::PostRefill;
use thiserror::Error;

/// Errors produced while validating runtime configuration.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    /// A required duration was configured as zero.
    #[error("{name} must be greater than zero")]
    ZeroDuration {
        /// Name of the invalid setting.
        name: &'static str,
    },
    /// The configured player count is outside the supported range.
    #[error("players must be between 2 and 4, got {value}")]
    InvalidPlayers {
        /// The invalid value.
        value: u8,
    },
    /// Command-line parsing failed.
    #[error("invalid command-line arguments: {message}")]
    CommandLine {
        /// Parser error message.
        message: String,
    },
}

/// Runtime settings for the HTTP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    bind: SocketAddr,
    log_dir: PathBuf,
    default_seed: Option<u64>,
    start_timeout: Duration,
    stall_grace: Duration,
    players: u8,
    replay_root: PathBuf,
    post_refill: PostRefill,
}

impl ServerConfig {
    /// Builds and validates runtime configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when either duration is zero.
    pub fn from_parts(
        bind: SocketAddr,
        log_dir: PathBuf,
        default_seed: Option<u64>,
        start_timeout_ms: u64,
        stall_grace_ms: u64,
        players: u8,
    ) -> Result<Self, ConfigError> {
        if start_timeout_ms == 0 {
            return Err(ConfigError::ZeroDuration {
                name: "start_timeout_ms",
            });
        }
        if stall_grace_ms == 0 {
            return Err(ConfigError::ZeroDuration {
                name: "stall_grace_ms",
            });
        }
        if !(2..=4).contains(&players) {
            return Err(ConfigError::InvalidPlayers { value: players });
        }

        Ok(Self {
            bind,
            log_dir,
            default_seed,
            start_timeout: Duration::from_millis(start_timeout_ms),
            stall_grace: Duration::from_millis(stall_grace_ms),
            players,
            replay_root: PathBuf::from("data/raw"),
            post_refill: PostRefill::Manual,
        })
    }

    /// Returns a copy of this configuration with a different replay root.
    pub fn with_replay_root(mut self, replay_root: impl Into<PathBuf>) -> Self {
        self.replay_root = replay_root.into();
        self
    }

    /// Returns the HTTP bind address.
    pub fn bind(&self) -> SocketAddr {
        self.bind
    }

    /// Returns the configured JSONL log root.
    pub fn log_dir(&self) -> &std::path::Path {
        &self.log_dir
    }

    /// Returns the configured default seed, if any.
    pub const fn default_seed(&self) -> Option<u64> {
        self.default_seed
    }

    /// Returns the start barrier timeout.
    pub fn start_timeout(&self) -> Duration {
        self.start_timeout
    }

    /// Returns the stall grace period.
    pub fn stall_grace(&self) -> Duration {
        self.stall_grace
    }

    /// Returns the configured number of players for the implicit lobby.
    pub const fn players(&self) -> u8 {
        self.players
    }

    /// Returns the root directory containing collector replay runs.
    pub fn replay_root(&self) -> &std::path::Path {
        &self.replay_root
    }

    /// Returns a copy with the Post refill mode replaced.
    #[must_use]
    pub fn with_post_refill(mut self, post_refill: PostRefill) -> Self {
        self.post_refill = post_refill;
        self
    }

    /// Returns who refills emptied Post Piles in games this server creates.
    pub const fn post_refill(&self) -> PostRefill {
        self.post_refill
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_from_args(args: &[&str]) -> Result<ServerConfig, ConfigError> {
        let args = std::iter::once("dutch-blitz-server".to_owned())
            .chain(args.iter().map(|arg| (*arg).to_owned()));
        crate::config_from_args(args)
    }

    #[test]
    fn cli_args_override_defaults() {
        let config = config_from_args(&[
            "--bind",
            "127.0.0.1:9090",
            "--log-dir",
            "/tmp/dbz-logs",
            "--seed",
            "12345",
            "--start-timeout-ms",
            "5000",
            "--stall-grace-ms",
            "250",
        ])
        .expect("valid CLI config");

        assert_eq!(config.bind().to_string(), "127.0.0.1:9090");
        assert_eq!(config.log_dir(), std::path::Path::new("/tmp/dbz-logs"));
        assert_eq!(config.default_seed(), Some(12345));
        assert_eq!(config.start_timeout(), Duration::from_millis(5000));
        assert_eq!(config.stall_grace(), Duration::from_millis(250));
    }

    #[test]
    fn config_rejects_zero_start_timeout() {
        let error = config_from_args(&["--start-timeout-ms", "0"])
            .expect_err("zero start timeout should be rejected");

        assert_eq!(
            error,
            ConfigError::ZeroDuration {
                name: "start_timeout_ms"
            }
        );
    }

    #[test]
    fn config_rejects_zero_stall_grace() {
        let error = config_from_args(&["--stall-grace-ms", "0"])
            .expect_err("zero stall grace should be rejected");

        assert_eq!(
            error,
            ConfigError::ZeroDuration {
                name: "stall_grace_ms"
            }
        );
    }

    #[test]
    fn config_rejects_unknown_flag() {
        let error =
            config_from_args(&["--not-a-real-flag"]).expect_err("unknown flag should be rejected");

        assert!(matches!(error, ConfigError::CommandLine { .. }));
    }

    #[test]
    fn config_rejects_invalid_players() {
        let error = config_from_args(&["--players", "5"]).expect_err("invalid player count");

        assert_eq!(error, ConfigError::InvalidPlayers { value: 5 });
    }

    #[test]
    fn replay_root_defaults_to_data_raw() {
        let config = config_from_args(&[]).expect("valid default config");

        assert_eq!(config.replay_root(), std::path::Path::new("data/raw"));
    }

    #[test]
    fn post_refill_defaults_to_manual() {
        let config = config_from_args(&[]).expect("valid default config");

        assert_eq!(config.post_refill(), PostRefill::Manual);
    }

    #[test]
    fn post_refill_accepts_automatic_opt_out() {
        let config =
            config_from_args(&["--post-refill", "automatic"]).expect("valid automatic config");

        assert_eq!(config.post_refill(), PostRefill::Automatic);
    }

    #[test]
    fn post_refill_rejects_unknown_mode() {
        let error = config_from_args(&["--post-refill", "sometimes"])
            .expect_err("unknown refill mode should be rejected");

        assert!(matches!(error, ConfigError::CommandLine { .. }));
    }

    #[test]
    fn replay_root_accepts_cli_override() {
        let config =
            config_from_args(&["--replay-root", "/tmp/dbz-replays"]).expect("valid CLI config");

        assert_eq!(
            config.replay_root(),
            std::path::Path::new("/tmp/dbz-replays")
        );
    }

    #[test]
    fn with_replay_root_builder_keeps_other_settings() {
        let config = config_from_args(&["--bind", "127.0.0.1:9090"])
            .expect("valid CLI config")
            .with_replay_root("fixtures/replays");

        assert_eq!(config.bind().to_string(), "127.0.0.1:9090");
        assert_eq!(
            config.replay_root(),
            std::path::Path::new("fixtures/replays")
        );
    }
}
