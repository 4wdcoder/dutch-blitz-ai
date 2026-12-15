//! Wire DTOs shared by the server and future clients.
//!
//! The waiting view deliberately contains empty card collections: no cards are
//! dealt before the start barrier, and hidden cards are never public.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Who refills emptied Post Piles from the owner's Blitz top.
///
/// Re-exported from `dutch-blitz-core`, which owns the single definition
/// shared by game configuration and this wire view.
pub use dutch_blitz_core::PostRefill;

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

/// Request body for `POST /v1/games/{game_id}/players`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinGameRequest {
    /// Display-only player name; names need not be unique.
    pub name: String,
}

/// Response body for a successful join.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinGameResponse {
    /// Unique player identifier.
    pub player_id: String,
    /// Opaque bearer token required by authenticated endpoints.
    ///
    /// The token is returned only here. It must never appear in public views,
    /// activity events, or logs.
    pub player_token: String,
    /// Zero-based seat in join order.
    pub seat: u8,
    /// Deck design assigned from the seat.
    pub deck_design: DeckDesign,
}

/// Request body for `POST /v1/join` (server-configured lobby).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinLobbyRequest {
    /// Display-only player name; names need not be unique.
    pub name: String,
    /// Optional client-generated idempotency key.
    #[serde(default)]
    pub join_id: Option<String>,
}

/// Response body for a successful `POST /v1/join`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinLobbyResponse {
    /// Game identifier of the lobby the player joined.
    pub game_id: String,
    /// Unique player identifier.
    pub player_id: String,
    /// Opaque bearer token required by authenticated endpoints.
    ///
    /// The token is returned only here. It must never appear in public views,
    /// activity events, or logs.
    pub player_token: String,
    /// Zero-based seat in join order.
    pub seat: u8,
    /// Deck design assigned from the seat.
    pub deck_design: DeckDesign,
}

/// Response body for `GET /v1/games/{game_id}/me`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeResponse {
    /// Authenticated player identifier.
    pub you: String,
    /// Current public view.
    pub view: Arc<PublicGameView>,
}

/// Response body for a released start barrier.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartGameResponse {
    /// Authenticated player identifier.
    pub you: String,
    /// RFC 3339 UTC timestamp shared by every caller released together.
    pub started_at: String,
    /// Public state version shared by every caller released together.
    pub state_version: u64,
    /// Public view at the moment the barrier released.
    pub view: Arc<PublicGameView>,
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
    /// Who refills emptied Post Piles: the player (Manual, the default)
    /// or the server automatically (Automatic opt-out). Clients branch
    /// on this before playing a single-card Post, whose effect on the
    /// Blitz pile depends on the mode.
    #[serde(default)]
    pub post_refill: PostRefill,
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
    /// Returns the display name for `player_id`, using the documented fallback chain.
    pub fn player_name(&self, player_id: &str) -> String {
        if let Some(score) = self.scores.iter().find(|s| s.player_id == player_id) {
            if !score.name.is_empty() {
                return score.name.clone();
            }
        }
        if let Some(player) = self.players.iter().find(|p| p.player_id == player_id) {
            if !player.name.is_empty() {
                return player.name.clone();
            }
            return format!("seat {}", player.seat);
        }
        player_id.to_string()
    }

    /// Returns the public view for a newly created, not-yet-started game.
    pub fn waiting(game_id: impl Into<String>, target_score: u32) -> Self {
        Self {
            game_id: game_id.into(),
            phase: GamePhase::Waiting,
            round: 0,
            target_score,
            post_refill: PostRefill::Manual,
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
    /// The roster is full and waiting for every player to call start.
    Ready,
    /// A round is active.
    InProgress,
    /// The round is scored and waiting for the next start barrier.
    RoundOver,
    /// The game is over; no further joins or starts are accepted.
    Finished,
}

/// The shared Dutch Piles, grouped by color.
///
/// Each color maps to a list of piles in creation order; a color with no
/// piles is an empty list. Multiple piles of the same color may coexist,
/// because a 1 always starts a new pile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DutchPilesView {
    /// Blue Dutch Piles.
    pub blue: Vec<DutchPileView>,
    /// Red Dutch Piles.
    pub red: Vec<DutchPileView>,
    /// Yellow Dutch Piles.
    pub yellow: Vec<DutchPileView>,
    /// Green Dutch Piles.
    pub green: Vec<DutchPileView>,
}

impl DutchPilesView {
    /// Returns four empty Dutch Pile lists.
    pub fn empty() -> Self {
        Self {
            blue: Vec::new(),
            red: Vec::new(),
            yellow: Vec::new(),
            green: Vec::new(),
        }
    }

    /// Returns the piles for `color`.
    #[must_use]
    pub fn piles_for(&self, color: CardColor) -> &[DutchPileView] {
        match color {
            CardColor::Blue => &self.blue,
            CardColor::Red => &self.red,
            CardColor::Yellow => &self.yellow,
            CardColor::Green => &self.green,
        }
    }

    /// Returns whether `number` may be played onto any pile of `color`.
    ///
    /// A 1 is always legal because it starts a new pile.
    #[must_use]
    pub fn accepts(&self, color: CardColor, number: u8) -> bool {
        if number == 1 {
            return true;
        }
        self.piles_for(color)
            .iter()
            .any(|pile| pile.accepts(number))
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

    /// Returns whether `number` may be appended to this pile.
    #[must_use]
    pub fn accepts(&self, number: u8) -> bool {
        match self.top {
            None => number == 1,
            Some(top) => top < 10 && number == top + 1,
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

impl CardColor {
    /// Returns `true` for boy colors (blue/red), `false` for girl colors (yellow/green).
    ///
    /// Mirrors `dutch_blitz_core::Color::gender`.
    #[must_use]
    pub const fn gender(self) -> bool {
        matches!(self, Self::Blue | Self::Red)
    }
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

impl DeckDesign {
    /// Returns the deck design assigned to a zero-based seat.
    ///
    /// Seats beyond the supported player range have no deck design.
    pub const fn for_seat(seat: u8) -> Option<Self> {
        match seat {
            0 => Some(Self::Pump),
            1 => Some(Self::Carriage),
            2 => Some(Self::Pail),
            3 => Some(Self::Plow),
            _ => None,
        }
    }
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

/// Request body for `POST /v1/games/{game_id}/actions`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionRequest {
    /// Client-generated idempotency key.
    pub action_id: String,
    /// The action to apply.
    pub action: GameAction,
}

/// Response body for a submitted action, whether applied or a silent no-op.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionResponse {
    /// State version after the request (unchanged for a silent no-op).
    pub state_version: u64,
    /// Public view after the request.
    pub view: Arc<PublicGameView>,
}

/// One gameplay action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GameAction {
    /// Play a card to a shared Dutch Pile.
    PlayToDutch {
        /// Source of the card.
        source: ActionSource,
        /// Identifier of the card being played.
        card_id: String,
        /// Color of the Dutch Pile to start or extend. A 1 starts a new
        /// pile of this color even if one already exists; any other number
        /// extends the first same-color pile whose top is one lower.
        target_color: CardColor,
    },
    /// Move a card to one of the acting player's Post Piles.
    MoveToPost {
        /// Source of the card.
        source: ActionSource,
        /// Identifier of the card being moved.
        card_id: String,
        /// Zero-based index of the target Post Pile.
        target_post: u8,
    },
    /// Deal the next group of cards from hand onto the Wood Pile.
    DealWood,
    /// Recycle the Wood Pile into a new hand.
    RecycleHand,
}

impl GameAction {
    /// Returns whether an accepted action of this kind counts as
    /// round-advancing progress for stall detection.
    ///
    /// Dutch plays and Post moves advance the round; dealing and recycling
    /// only rearrange a player's own hand/Wood cards, so they never count
    /// as progress and can neither suppress nor invalidate a scheduled
    /// stall rotation. The match is exhaustive on purpose: a new variant
    /// must be classified here before the workspace compiles again.
    #[must_use]
    pub const fn is_round_advancing(&self) -> bool {
        match self {
            Self::PlayToDutch { .. } | Self::MoveToPost { .. } => true,
            Self::DealWood | Self::RecycleHand => false,
        }
    }
}

/// Source of a card for an action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "pile", rename_all = "snake_case")]
pub enum ActionSource {
    /// A Post Pile owned by the acting player.
    Post {
        /// Zero-based Post Pile index.
        index: u8,
    },
    /// The acting player's Blitz top.
    Blitz,
    /// The acting player's visible Wood top.
    Wood,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_view_serializes_without_card_objects() {
        let view = PublicGameView::waiting("7f4f6d5e-6b8e-4b0a-9d0a-3e0e3f7a8f20", 75);

        let value = serde_json::to_value(&view).expect("waiting view should serialize");
        assert_eq!(value["phase"], "waiting");
        assert_eq!(value["post_refill"], "manual");
        assert!(value["players"]
            .as_array()
            .expect("players array")
            .is_empty());

        for color in ["blue", "red", "yellow", "green"] {
            let piles = value["dutch_piles"][color]
                .as_array()
                .expect("Dutch Pile array");
            assert!(piles.is_empty(), "{color} Dutch Piles should be empty");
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

    #[test]
    fn round_advancing_classification_covers_every_action_variant() {
        assert!(GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p1:blue:1".to_owned(),
            target_color: CardColor::Blue,
        }
        .is_round_advancing());
        assert!(GameAction::MoveToPost {
            source: ActionSource::Post { index: 0 },
            card_id: "p1:blue:1".to_owned(),
            target_post: 1,
        }
        .is_round_advancing());
        assert!(!GameAction::DealWood.is_round_advancing());
        assert!(!GameAction::RecycleHand.is_round_advancing());
    }

    #[test]
    fn phases_serialize_as_stable_snake_case_codes() {
        let cases = [
            (GamePhase::Waiting, "waiting"),
            (GamePhase::Ready, "ready"),
            (GamePhase::InProgress, "in_progress"),
            (GamePhase::RoundOver, "round_over"),
            (GamePhase::Finished, "finished"),
        ];

        for (phase, expected) in cases {
            let value = serde_json::to_value(phase).expect("phase should serialize");
            assert_eq!(value, expected);
        }
    }

    #[test]
    fn join_response_serializes_the_documented_fields() {
        let response = JoinGameResponse {
            player_id: "1b4e2c3d-0000-4000-8000-000000000001".to_owned(),
            player_token: "opaque-token".to_owned(),
            seat: 2,
            deck_design: DeckDesign::Pail,
        };

        let value = serde_json::to_value(&response).expect("join response should serialize");

        assert_eq!(value["player_id"], "1b4e2c3d-0000-4000-8000-000000000001");
        assert_eq!(value["player_token"], "opaque-token");
        assert_eq!(value["seat"], 2);
        assert_eq!(value["deck_design"], "pail");
    }

    #[test]
    fn start_response_carries_the_shared_release_fields() {
        let response = StartGameResponse {
            you: "player-1".to_owned(),
            started_at: "2026-11-20T12:34:56.789Z".to_owned(),
            state_version: 3,
            view: std::sync::Arc::new(PublicGameView::waiting("game-1", 75)),
        };

        let value = serde_json::to_value(&response).expect("start response should serialize");

        assert_eq!(value["you"], "player-1");
        assert_eq!(value["started_at"], "2026-11-20T12:34:56.789Z");
        assert_eq!(value["state_version"], 3);
        assert_eq!(value["view"]["game_id"], "game-1");
        assert!(value.get("error").is_none());
    }

    #[test]
    fn player_name_fallback_chain() {
        use super::{DeckDesign, PlayerScoreView, PlayerView};

        // score name
        let mut view = PublicGameView::waiting("g", 75);
        view.scores = vec![PlayerScoreView {
            player_id: "p1".to_string(),
            name: "ScoreName".to_string(),
            score: 0,
            round_score: 0,
        }];
        view.players = vec![PlayerView {
            player_id: "p1".to_string(),
            name: "PlayerName".to_string(),
            seat: 2,
            deck_design: DeckDesign::Pail,
            post_piles: vec![],
            blitz_count: 0,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }];
        assert_eq!(view.player_name("p1"), "ScoreName");

        // player name (empty score name)
        view.scores[0].name = String::new();
        assert_eq!(view.player_name("p1"), "PlayerName");

        // seat fallback (empty player name)
        view.players[0].name = String::new();
        assert_eq!(view.player_name("p1"), "seat 2");

        // raw id (no matching player)
        assert_eq!(view.player_name("unknown-id"), "unknown-id");
    }

    #[test]
    fn seats_map_to_deck_designs_in_design_order() {
        let designs: Vec<DeckDesign> = (0..4)
            .map(|seat| DeckDesign::for_seat(seat).expect("supported seat"))
            .collect();

        assert_eq!(
            designs,
            vec![
                DeckDesign::Pump,
                DeckDesign::Carriage,
                DeckDesign::Pail,
                DeckDesign::Plow
            ]
        );
        assert_eq!(DeckDesign::for_seat(4), None);
    }
}
