//! Wire DTOs shared by the server and future clients.
//!
//! The waiting view deliberately contains empty card collections: no cards are
//! dealt before the start barrier, and hidden cards are never public.

use serde::{Deserialize, Serialize};

/// Request body for `POST /v1/games`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateGameRequest {
    /// Number of players, which must be 2, 3, or 4.
    pub player_count: u8,
    /// Optional RNG seed supplied by the caller.
    #[serde(default)]
    pub seed: Option<u64>,
    /// Optional target score; defaults to 75 when omitted.
    #[serde(default)]
    pub target_score: Option<u32>,
}

/// Response body for a successful game creation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateGameResponse {
    /// Unique game identifier.
    pub game_id: String,
    /// Current game phase.
    pub status: GamePhase,
    /// Derived and validated game configuration.
    pub config: DerivedConfig,
}

/// Publicly visible derived configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DerivedConfig {
    /// Number of players.
    pub player_count: u8,
    /// Winning score.
    pub target_score: u32,
    /// Number of Post Piles per player.
    pub post_piles: u8,
    /// Sum at or below which a deal is accepted.
    pub redeal_threshold: u8,
}

/// Response body for `GET /healthz`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    /// Liveness status.
    pub status: HealthStatus,
}

/// Liveness value returned by the health endpoint.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    /// The server is running.
    Ok,
}

/// Public game state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicGameView {
    /// Unique game identifier.
    pub game_id: String,
    /// Current game phase.
    pub phase: GamePhase,
    /// Round number; zero before the first start barrier.
    pub round: u32,
    /// Winning score.
    pub target_score: u32,
    /// Monotonic public state version.
    pub state_version: u64,
    /// Time the current round started, when applicable.
    pub started_at: Option<String>,
    /// Public scores.
    pub scores: Vec<PlayerScoreView>,
    /// Shared Dutch Piles.
    pub dutch_piles: DutchPilesView,
    /// Public player state.
    pub players: Vec<PlayerView>,
    /// Player who emptied their Blitz Pile, when applicable.
    pub blitzer: Option<String>,
    /// Winning player identifiers, when applicable.
    pub winners: Vec<String>,
}

impl PublicGameView {
    /// Returns the public view for a newly created, not-yet-started game.
    pub fn waiting(game_id: impl Into<String>, target_score: u32) -> Self {
        Self {
            game_id: game_id.into(),
            phase: GamePhase::Waiting,
            round: 0,
            target_score,
            state_version: 0,
            started_at: None,
            scores: Vec::new(),
            dutch_piles: DutchPilesView::empty(),
            players: Vec::new(),
            blitzer: None,
            winners: Vec::new(),
        }
    }
}

/// Game phase serialized in public responses.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GamePhase {
    /// Fewer players have joined than the configured count.
    Waiting,
}

/// The four shared Dutch Piles.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DutchPilesView {
    /// Blue Dutch Pile.
    pub blue: DutchPileView,
    /// Red Dutch Pile.
    pub red: DutchPileView,
    /// Yellow Dutch Pile.
    pub yellow: DutchPileView,
    /// Green Dutch Pile.
    pub green: DutchPileView,
}

impl DutchPilesView {
    /// Returns four empty Dutch Piles.
    pub fn empty() -> Self {
        Self {
            blue: DutchPileView::empty(),
            red: DutchPileView::empty(),
            yellow: DutchPileView::empty(),
            green: DutchPileView::empty(),
        }
    }
}

/// One shared Dutch Pile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DutchPileView {
    /// Cards in the pile, bottom to top.
    pub cards: Vec<PublicCard>,
    /// Highest number in the pile, when non-empty.
    pub top: Option<u8>,
    /// Whether the pile contains a 10.
    pub complete: bool,
}

impl DutchPileView {
    /// Returns an empty Dutch Pile.
    pub fn empty() -> Self {
        Self {
            cards: Vec::new(),
            top: None,
            complete: false,
        }
    }
}

/// A card that is safe to expose publicly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicCard {
    /// Stable card identifier, such as `p1:blue:5`.
    pub id: String,
    /// Identifier of the player who owns the card.
    pub owner: String,
    /// Card color.
    pub color: CardColor,
    /// Card number from 1 through 10.
    pub number: u8,
}

/// Card colors used by the game.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CardColor {
    /// Blue card.
    Blue,
    /// Red card.
    Red,
    /// Yellow card.
    Yellow,
    /// Green card.
    Green,
}

/// Public score for one player.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlayerScoreView {
    /// Player identifier.
    pub player_id: String,
    /// Display name.
    pub name: String,
    /// Cumulative score.
    pub score: i32,
    /// Score for the current round.
    pub round_score: i32,
}

/// Public state for one player.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlayerView {
    /// Player identifier.
    pub player_id: String,
    /// Display name.
    pub name: String,
    /// Zero-based seat.
    pub seat: u8,
    /// Assigned deck design.
    pub deck_design: DeckDesign,
    /// Public Post Piles, bottom to top.
    pub post_piles: Vec<Vec<PublicCard>>,
    /// Number of cards remaining in the Blitz Pile.
    pub blitz_count: usize,
    /// Face-up Blitz top card, when present.
    pub blitz_top: Option<PublicCard>,
    /// Number of cards in the Wood Pile.
    pub wood_count: usize,
    /// Visible Wood top card, when present.
    pub wood_top: Option<PublicCard>,
    /// Number of cards in hand.
    pub hand_count: usize,
}

/// Deck design assigned by seat order.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DeckDesign {
    /// Seat zero deck.
    Pump,
    /// Seat one deck.
    Carriage,
    /// Seat two deck.
    Pail,
    /// Seat three deck.
    Plow,
}

/// Standard error envelope returned by the API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorResponse {
    /// Error details.
    pub error: ErrorBody,
}

/// Details of a standard API error.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorBody {
    /// Stable machine-readable code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_view_serializes_without_card_objects() {
        let view = PublicGameView::waiting("7f4f6d5e-6b8e-4b0a-9d0a-3e0e3f7a8f20", 75);

        let value = serde_json::to_value(&view).expect("waiting view should serialize");
        assert_eq!(value["phase"], "waiting");
        assert!(value["players"]
            .as_array()
            .expect("players array")
            .is_empty());

        for color in ["blue", "red", "yellow", "green"] {
            let cards = value["dutch_piles"][color]["cards"]
                .as_array()
                .expect("Dutch Pile card array");
            assert!(cards.is_empty(), "{color} Dutch Pile should be empty");
        }

        let json = value.to_string();
        for forbidden in [
            "\"id\"",
            "\"owner\"",
            "\"color\"",
            "\"number\"",
            "post_piles",
        ] {
            assert!(!json.contains(forbidden), "waiting view leaked {forbidden}");
        }
    }
}
