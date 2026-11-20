//! Pure domain logic for Dutch Blitz.
//!
//! This crate has no runtime, network, or filesystem dependencies. It owns
//! validated configuration values that are shared by the server and protocol.

use thiserror::Error;

/// Default target score from `DESIGN.md`.
pub const DEFAULT_TARGET_SCORE: u32 = 75;

/// Sum threshold used by the deterministic redeal check.
pub const REDEAL_THRESHOLD: u8 = 30;

/// Errors produced while validating game configuration.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    /// The requested player count is outside the supported range.
    #[error("player count must be 2, 3, or 4; got {value}")]
    InvalidPlayerCount {
        /// Unsupported player count supplied by the caller.
        value: u8,
    },
    /// The requested target score is not usable.
    #[error("target score must be greater than zero")]
    InvalidTargetScore,
}

/// Validated number of players in a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerCount(u8);

impl TryFrom<u8> for PlayerCount {
    type Error = ConfigError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            2..=4 => Ok(Self(value)),
            _ => Err(ConfigError::InvalidPlayerCount { value }),
        }
    }
}

impl PlayerCount {
    /// Returns the numeric player count.
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Returns the number of Post Piles each player uses.
    pub const fn post_piles(self) -> u8 {
        if self.0 == 2 {
            5
        } else {
            3
        }
    }
}

/// Validated winning score for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetScore(u32);

impl TryFrom<u32> for TargetScore {
    type Error = ConfigError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if value == 0 {
            Err(ConfigError::InvalidTargetScore)
        } else {
            Ok(Self(value))
        }
    }
}

impl TargetScore {
    /// Returns the numeric target score.
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Validated configuration for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameConfig {
    player_count: PlayerCount,
    target_score: TargetScore,
    seed: Option<u64>,
}

impl GameConfig {
    /// Builds and validates a game configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when `player_count` is not 2, 3, or 4 or when
    /// `target_score` is zero.
    pub fn new(
        player_count: u8,
        target_score: u32,
        seed: Option<u64>,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            player_count: PlayerCount::try_from(player_count)?,
            target_score: TargetScore::try_from(target_score)?,
            seed,
        })
    }

    /// Returns the validated player count.
    pub const fn player_count(&self) -> PlayerCount {
        self.player_count
    }

    /// Returns the target score.
    pub const fn target_score(&self) -> u32 {
        self.target_score.get()
    }

    /// Returns the derived Post Pile count for every player.
    pub const fn post_piles(&self) -> u8 {
        self.player_count.post_piles()
    }

    /// Returns the derived redeal threshold.
    pub const fn redeal_threshold(&self) -> u8 {
        REDEAL_THRESHOLD
    }

    /// Returns the stored RNG seed, when one was supplied or generated.
    pub const fn seed(&self) -> Option<u64> {
        self.seed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_uses_five_post_piles_for_two_players() {
        let config = GameConfig::new(2, 75, None).expect("valid two-player config");

        assert_eq!(config.post_piles(), 5);
    }

    #[test]
    fn config_uses_three_post_piles_for_three_players() {
        let config = GameConfig::new(3, 75, None).expect("valid three-player config");

        assert_eq!(config.post_piles(), 3);
    }

    #[test]
    fn config_uses_three_post_piles_for_four_players() {
        let config = GameConfig::new(4, 75, None).expect("valid four-player config");

        assert_eq!(config.post_piles(), 3);
    }

    #[test]
    fn config_uses_the_documented_redeal_threshold() {
        let config = GameConfig::new(4, 90, Some(7)).expect("valid config with seed");

        assert_eq!(config.redeal_threshold(), 30);
    }

    #[test]
    fn config_preserves_the_requested_seed() {
        let config = GameConfig::new(2, 75, Some(12345)).expect("valid config with seed");

        assert_eq!(config.seed(), Some(12345));
    }

    #[test]
    fn config_rejects_one_player() {
        assert!(matches!(
            GameConfig::new(1, 75, None),
            Err(ConfigError::InvalidPlayerCount { value: 1 })
        ));
    }

    #[test]
    fn config_rejects_five_players() {
        assert!(matches!(
            GameConfig::new(5, 75, None),
            Err(ConfigError::InvalidPlayerCount { value: 5 })
        ));
    }

    #[test]
    fn config_rejects_a_zero_target_score() {
        assert!(matches!(
            GameConfig::new(2, 0, None),
            Err(ConfigError::InvalidTargetScore)
        ));
    }
}
