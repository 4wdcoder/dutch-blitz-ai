//! Server runtime configuration.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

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

        Ok(Self {
            bind,
            log_dir,
            default_seed,
            start_timeout: Duration::from_millis(start_timeout_ms),
            stall_grace: Duration::from_millis(stall_grace_ms),
        })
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
}
