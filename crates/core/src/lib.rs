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

/// Who refills an emptied Post Pile from the owner's Blitz top.
///
/// `Manual` (the default) makes refill a player decision: an emptied Post
/// Pile stays empty until the owner fills it by moving the Blitz top onto
/// it. `Automatic` restores the server-enforced refill the moment a Post
/// Pile becomes empty, for legacy comparisons against games and training
/// data recorded under those rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostRefill {
    /// The player fills an empty Post Pile from their Blitz top when they
    /// choose; the server never refills on its own.
    #[default]
    Manual,
    /// The server refills an emptied Post Pile from the Blitz top
    /// immediately, as part of the action that emptied it.
    Automatic,
}

/// Validated configuration for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameConfig {
    player_count: PlayerCount,
    target_score: TargetScore,
    seed: Option<u64>,
    post_refill: PostRefill,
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
            post_refill: PostRefill::Manual,
        })
    }

    /// Returns a copy with the Post refill mode replaced.
    ///
    /// [`GameConfig::new`] defaults to [`PostRefill::Manual`]; opt into
    /// [`PostRefill::Automatic`] for legacy rule comparisons.
    #[must_use]
    pub const fn with_post_refill(mut self, post_refill: PostRefill) -> Self {
        self.post_refill = post_refill;
        self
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

    /// Returns who refills emptied Post Piles in this game.
    pub const fn post_refill(&self) -> PostRefill {
        self.post_refill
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
    fn config_defaults_to_manual_post_refill() {
        let config = GameConfig::new(2, 75, None).expect("valid two-player config");

        assert_eq!(config.post_refill(), PostRefill::Manual);
        assert_eq!(PostRefill::default(), PostRefill::Manual);
    }

    #[test]
    fn config_builder_opts_into_automatic_post_refill() {
        let config = GameConfig::new(2, 75, None)
            .expect("valid two-player config")
            .with_post_refill(PostRefill::Automatic);

        assert_eq!(config.post_refill(), PostRefill::Automatic);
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

use rand::seq::SliceRandom;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use serde::{Deserialize, Serialize};

/// Card color used by the rules engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    /// Blue card.
    Blue,
    /// Red card.
    Red,
    /// Yellow card.
    Yellow,
    /// Green card.
    Green,
}

impl Color {
    /// Returns the gender associated with this color.
    #[must_use]
    pub const fn gender(self) -> Gender {
        match self {
            Self::Blue | Self::Red => Gender::Boy,
            Self::Yellow | Self::Green => Gender::Girl,
        }
    }

    /// Lowercase string form used in card identifiers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Green => "green",
        }
    }
}

/// Gender of a card's illustration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gender {
    /// Boy illustration.
    Boy,
    /// Girl illustration.
    Girl,
}

/// A single card in the hidden game state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// Stable card identifier, such as `p1:blue:5`.
    pub id: String,
    /// Identifier of the player who owns the card.
    pub owner: String,
    /// Card color.
    pub color: Color,
    /// Card number from 1 through 10.
    pub number: u8,
}

/// Hidden state for one player during a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerState {
    /// Player identifier.
    pub player_id: String,
    /// Zero-based seat.
    pub seat: u8,
    /// Post Piles, bottom to top.
    pub post_piles: Vec<Vec<Card>>,
    /// Blitz Pile, bottom to top; the last card is the face-up top.
    pub blitz: Vec<Card>,
    /// Hand, bottom to top.
    pub hand: Vec<Card>,
    /// Wood Pile, bottom to top; the last card is the visible top.
    pub wood: Vec<Card>,
}

/// A single shared Dutch Pile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DutchPile {
    /// Color of every card in this pile.
    pub color: Color,
    /// Cards in the pile, bottom to top.
    pub cards: Vec<Card>,
}

impl DutchPile {
    /// Returns whether `card` may be appended to this pile.
    ///
    /// An empty pile accepts only a 1; a non-empty pile accepts the next
    /// number in sequence, unless it is already complete at 10.
    #[must_use]
    pub fn accepts(&self, card: &Card) -> bool {
        if self.color != card.color {
            return false;
        }
        match self.cards.last() {
            None => card.number == 1,
            Some(top) => top.number < 10 && card.number == top.number + 1,
        }
    }
}

/// Full hidden state for a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenGameState {
    /// Round number.
    pub round: u32,
    /// Per-player hidden state.
    pub players: Vec<PlayerState>,
    /// Shared Dutch Piles in creation order. Multiple piles may share a color.
    pub dutch_piles: Vec<DutchPile>,
}

/// Deals one round for every player using the resolved seed.
///
/// The deal is deterministic: the same `master_seed`, `round`, player list,
/// and post-pile count always produce the same hidden state.
#[must_use]
pub fn deal_round(
    master_seed: u64,
    round: u32,
    players: &[(String, u8)],
    post_piles: u8,
) -> HiddenGameState {
    let hand_count = 40usize.saturating_sub(post_piles as usize + 10);
    let mut player_states = Vec::with_capacity(players.len());
    for (player_id, seat) in players {
        player_states.push(deal_player(
            master_seed,
            round,
            *seat,
            player_id,
            post_piles,
            hand_count,
        ));
    }

    HiddenGameState {
        round,
        players: player_states,
        dutch_piles: Vec::new(),
    }
}

fn deal_player(
    master_seed: u64,
    round: u32,
    seat: u8,
    player_id: &str,
    post_piles: u8,
    hand_count: usize,
) -> PlayerState {
    let player_seed = derive_seed(master_seed, round, seat);
    let post_count = post_piles as usize;
    let canonical = canonical_deck(player_id);
    let threshold = REDEAL_THRESHOLD;

    let mut rng = ChaCha20Rng::seed_from_u64(player_seed);

    for _attempt in 0..1000 {
        let mut deck = canonical.clone();
        deck.shuffle(&mut rng);

        let mut posts: Vec<Vec<Card>> = vec![Vec::new(); post_count];
        for index in 0..post_count {
            posts[index].push(deck[index].clone());
        }

        let blitz_start = post_count;
        let blitz_end = blitz_start + 10;
        let blitz: Vec<Card> = deck[blitz_start..blitz_end].to_vec();

        let hand_start = blitz_end;
        let hand_end = hand_start + hand_count;
        let hand: Vec<Card> = deck[hand_start..hand_end].to_vec();

        // Redeal check uses Post Piles 0, 1, and 2 plus the Blitz top. Extra
        // Post Piles (indices 3 and 4 in two-player games) are ignored.
        let sum = if post_count >= 3 {
            posts[0].last().map_or(0, |card| card.number)
                + posts[1].last().map_or(0, |card| card.number)
                + posts[2].last().map_or(0, |card| card.number)
                + blitz.last().map_or(0, |card| card.number)
        } else {
            0
        };

        let state = PlayerState {
            player_id: player_id.to_owned(),
            seat,
            post_piles: posts,
            blitz,
            hand,
            wood: Vec::new(),
        };

        if post_count < 3 || sum <= threshold {
            return state;
        }
        // Otherwise reshuffle with the same RNG stream and try again.
    }

    // Safety fallback: should be unreachable because the redeal loop terminates
    // well before the attempt cap in practice. Re-run one final deterministic
    // deal without the threshold check.
    let mut deck = canonical.clone();
    let mut fallback_rng = ChaCha20Rng::seed_from_u64(player_seed);
    deck.shuffle(&mut fallback_rng);
    let mut posts: Vec<Vec<Card>> = vec![Vec::new(); post_count];
    for index in 0..post_count {
        posts[index].push(deck[index].clone());
    }
    let blitz: Vec<Card> = deck[post_count..post_count + 10].to_vec();
    let hand: Vec<Card> = deck[post_count + 10..post_count + 10 + hand_count].to_vec();
    PlayerState {
        player_id: player_id.to_owned(),
        seat,
        post_piles: posts,
        blitz,
        hand,
        wood: Vec::new(),
    }
}

fn canonical_deck(player_id: &str) -> Vec<Card> {
    let mut cards = Vec::with_capacity(40);
    for color in [Color::Blue, Color::Red, Color::Yellow, Color::Green] {
        for number in 1..=10u8 {
            cards.push(Card {
                id: format!("{}:{}:{}", player_id, color.as_str(), number),
                owner: player_id.to_owned(),
                color,
                number,
            });
        }
    }
    cards
}

fn derive_seed(master_seed: u64, round: u32, seat: u8) -> u64 {
    let mut x = master_seed;
    x ^= (round as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= (seat as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11B9);
    x ^ (x >> 31)
}

#[cfg(test)]
mod deal_tests {
    use super::*;

    fn players(n: u8) -> Vec<(String, u8)> {
        (0..n)
            .map(|seat| (format!("p{}", seat + 1), seat))
            .collect()
    }

    #[test]
    fn two_player_deal_has_five_posts_and_counts() {
        let state = deal_round(1234, 1, &players(2), 5);
        for player in &state.players {
            assert_eq!(player.post_piles.len(), 5);
            assert_eq!(player.blitz.len(), 10);
            assert_eq!(player.hand.len(), 25);
            assert!(player.wood.is_empty());
            for pile in &player.post_piles {
                assert_eq!(pile.len(), 1);
            }
        }
    }

    #[test]
    fn three_and_four_player_deals_have_three_posts() {
        for n in [3u8, 4] {
            let state = deal_round(1234, 1, &players(n), 3);
            for player in &state.players {
                assert_eq!(player.post_piles.len(), 3);
                assert_eq!(player.blitz.len(), 10);
                assert_eq!(player.hand.len(), 27);
            }
        }
    }

    #[test]
    fn card_conservation_holds() {
        for n in [2u8, 3, 4] {
            let post_piles = if n == 2 { 5 } else { 3 };
            let state = deal_round(999, 1, &players(n), post_piles);
            for player in &state.players {
                let total = player.post_piles.iter().map(Vec::len).sum::<usize>()
                    + player.blitz.len()
                    + player.hand.len()
                    + player.wood.len();
                assert_eq!(total, 40);
            }
        }
    }

    #[test]
    fn same_seed_is_deterministic() {
        let a = deal_round(42, 1, &players(4), 3);
        let b = deal_round(42, 1, &players(4), 3);
        assert_eq!(a, b);
    }

    #[test]
    fn different_seed_differs() {
        let a = deal_round(42, 1, &players(4), 3);
        let b = deal_round(43, 1, &players(4), 3);
        assert_ne!(a, b);
    }

    #[test]
    fn redeal_check_stays_within_threshold() {
        let state = deal_round(7, 1, &players(2), 5);
        for player in &state.players {
            let sum = player.post_piles[0][0].number
                + player.post_piles[1][0].number
                + player.post_piles[2][0].number
                + player.blitz.last().unwrap().number;
            assert!(sum <= 30, "redeal sum {sum} exceeds threshold");
        }
    }

    #[test]
    fn blitz_top_is_last_card() {
        let state = deal_round(1234, 1, &players(2), 5);
        for player in &state.players {
            assert_eq!(player.blitz.len(), 10);
            // top exists
            assert!(player.blitz.last().is_some());
        }
    }
}

#[cfg(test)]
mod dutch_pile_tests {
    use super::*;

    fn card(color: Color, number: u8) -> Card {
        Card {
            id: format!("p:{}", number),
            owner: "p".to_string(),
            color,
            number,
        }
    }

    fn pile(color: Color, cards: Vec<Card>) -> DutchPile {
        DutchPile { color, cards }
    }

    #[test]
    fn empty_pile_accepts_only_one() {
        let p = pile(Color::Blue, Vec::new());
        assert!(p.accepts(&card(Color::Blue, 1)));
        assert!(!p.accepts(&card(Color::Blue, 2)));
        assert!(!p.accepts(&card(Color::Red, 1)));
    }

    #[test]
    fn nonempty_pile_accepts_next_number() {
        let p = pile(
            Color::Blue,
            vec![card(Color::Blue, 1), card(Color::Blue, 2)],
        );
        assert!(p.accepts(&card(Color::Blue, 3)));
        assert!(!p.accepts(&card(Color::Blue, 4)));
        assert!(!p.accepts(&card(Color::Blue, 2)));
        assert!(!p.accepts(&card(Color::Red, 3)));
    }

    #[test]
    fn complete_pile_locks_at_ten() {
        let p = pile(Color::Blue, vec![card(Color::Blue, 10)]);
        assert!(!p.accepts(&card(Color::Blue, 11)));
        assert!(!p.accepts(&card(Color::Blue, 1)));
    }

    #[test]
    fn deal_starts_with_no_piles() {
        let state = deal_round(1234, 1, &[(String::from("p1"), 0)], 3);
        assert!(state.dutch_piles.is_empty());
    }
}
