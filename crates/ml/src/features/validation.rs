//! Game-state validation for observable Dutch Blitz snapshots.
//!
//! This module defines the typed ingestion records produced by the headless
//! collector (`RawRecord`), a thin snapshot wrapper (`GameSnapshot`), and a
//! strict validator that rejects inconsistent public states instead of
//! repairing them.
//!
//! Validation consults only public fields of [`PublicGameView`]; no hidden
//! card identities are ever read.

use std::collections::HashSet;

use dutch_blitz_protocol::{
    CardColor, DeckDesign, GameAction, GamePhase, PlayerScoreView, PublicCard, PublicGameView,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors that can occur while ingesting a collector record.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IngestError {
    /// The input was not valid JSON for a collector record.
    #[error("invalid collector record JSON: {0}")]
    Json(String),
}

impl From<serde_json::Error> for IngestError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err.to_string())
    }
}

/// A candidate action recorded by the collector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RawCandidate {
    /// Human-readable label for the candidate.
    pub label: String,
    /// The action itself.
    pub action: GameAction,
}

/// A single record from a collector JSONL file.
///
/// Mirrors the tagged record format emitted by `crates/bot/src/bin/collect.rs`.
/// Malformed JSON or missing fields surface as serde errors.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind")]
#[allow(clippy::large_enum_variant)]
pub enum RawRecord {
    /// A recorded transition (observation before/after an action).
    #[serde(rename = "transition")]
    Transition {
        /// Game identifier.
        game_id: String,
        /// Master RNG seed.
        seed: u64,
        /// Round number.
        round: u32,
        /// Step counter within the game.
        step: u64,
        /// Acting player identifier.
        player_id: String,
        /// Acting player's seat.
        seat: u8,
        /// Configured policy name.
        policy: String,
        /// Public view before the action.
        observation_before: PublicGameView,
        /// Candidate actions considered.
        candidates: Vec<RawCandidate>,
        /// Action chosen.
        chosen: GameAction,
        /// Whether the action was accepted.
        accepted: bool,
        /// Public view after the action.
        observation_after: PublicGameView,
    },
    /// A recorded game-end summary.
    #[serde(rename = "game_end")]
    GameEnd {
        /// Game identifier.
        game_id: String,
        /// Master RNG seed.
        seed: u64,
        /// Whether the game finished normally.
        finished: bool,
        /// Final scores.
        scores: Vec<PlayerScoreView>,
        /// Winning player identifiers.
        winners: Vec<String>,
        /// Blitzer identifier, if any.
        blitzer: Option<String>,
    },
}

impl RawRecord {
    /// Parse a collector record from a JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, IngestError> {
        serde_json::from_str(input).map_err(IngestError::from)
    }

    /// Returns the kind tag of this record.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Transition { .. } => "transition",
            Self::GameEnd { .. } => "game_end",
        }
    }

    /// Returns the public view before the action, if this is a transition.
    pub fn observation_before(&self) -> Option<&PublicGameView> {
        match self {
            Self::Transition {
                observation_before, ..
            } => Some(observation_before),
            Self::GameEnd { .. } => None,
        }
    }

    /// Returns the public view after the action, if this is a transition.
    pub fn observation_after(&self) -> Option<&PublicGameView> {
        match self {
            Self::Transition {
                observation_after, ..
            } => Some(observation_after),
            Self::GameEnd { .. } => None,
        }
    }
}

/// A snapshot of public game state to be validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSnapshot {
    /// The public game view.
    pub view: PublicGameView,
}

impl GameSnapshot {
    /// Wrap a public view in a snapshot.
    pub fn new(view: PublicGameView) -> Self {
        Self { view }
    }
}

impl From<PublicGameView> for GameSnapshot {
    fn from(view: PublicGameView) -> Self {
        Self { view }
    }
}

impl AsRef<PublicGameView> for GameSnapshot {
    fn as_ref(&self) -> &PublicGameView {
        &self.view
    }
}

impl std::ops::Deref for GameSnapshot {
    type Target = PublicGameView;

    fn deref(&self) -> &Self::Target {
        &self.view
    }
}

/// Validation failures for a public game snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ValidationError {
    /// The same visible card id appears in more than one visible location.
    #[error("duplicate visible card: {id}")]
    DuplicateVisibleCard {
        /// The duplicated card id.
        id: String,
    },
    /// Counts disagree (for example a non-zero count with a missing top).
    #[error("inconsistent count: {message}")]
    InconsistentCount {
        /// Human-readable detail.
        message: String,
    },
    /// A pile is malformed (non-consecutive, bad top, too many piles, ...).
    #[error("malformed pile: {message}")]
    MalformedPile {
        /// Human-readable detail.
        message: String,
    },
    /// Player data is inconsistent (ids, seats, counts, scores, ...).
    #[error("bad player data: {message}")]
    BadPlayerData {
        /// Human-readable detail.
        message: String,
    },
    /// Game metadata is inconsistent (phase, round, target score, ...).
    #[error("bad game metadata: {message}")]
    BadGameMetadata {
        /// Human-readable detail.
        message: String,
    },
}

/// A type that exposes a [`PublicGameView`] reference.
pub trait GameViewRef {
    /// Returns the underlying public view.
    fn as_game_view(&self) -> &PublicGameView;
}

impl GameViewRef for GameSnapshot {
    fn as_game_view(&self) -> &PublicGameView {
        &self.view
    }
}

impl GameViewRef for PublicGameView {
    fn as_game_view(&self) -> &PublicGameView {
        self
    }
}

/// Validate a public game snapshot.
pub fn validate<T>(snapshot: &T) -> Result<(), ValidationError>
where
    T: GameViewRef,
{
    let view = snapshot.as_game_view();

    // --- game metadata ---
    if view.game_id.is_empty() {
        return Err(ValidationError::BadGameMetadata {
            message: "game_id must not be empty".to_owned(),
        });
    }
    if view.target_score == 0 {
        return Err(ValidationError::BadGameMetadata {
            message: "target_score must be greater than zero".to_owned(),
        });
    }
    match view.phase {
        GamePhase::Waiting | GamePhase::Ready => {
            if view.round != 0 {
                return Err(ValidationError::BadGameMetadata {
                    message: "waiting/ready phase requires round 0".to_owned(),
                });
            }
        }
        GamePhase::InProgress | GamePhase::RoundOver | GamePhase::Finished => {
            if view.round == 0 {
                return Err(ValidationError::BadGameMetadata {
                    message: "active phase requires round >= 1".to_owned(),
                });
            }
        }
    }

    // --- waiting states may be empty ---
    if view.players.is_empty() {
        if view.phase != GamePhase::Waiting {
            return Err(ValidationError::BadPlayerData {
                message: "non-waiting phase requires players".to_owned(),
            });
        }
        if !view.scores.is_empty() {
            return Err(ValidationError::BadPlayerData {
                message: "waiting state with no players must have no scores".to_owned(),
            });
        }
        return Ok(());
    }

    // --- players ---
    let n = view.players.len();
    if !(2..=4).contains(&n) {
        return Err(ValidationError::BadPlayerData {
            message: format!("player count must be 2..=4, got {n}"),
        });
    }

    let mut player_ids: HashSet<String> = HashSet::new();
    let mut seats: HashSet<u8> = HashSet::new();
    for player in &view.players {
        if !player_ids.insert(player.player_id.clone()) {
            return Err(ValidationError::BadPlayerData {
                message: format!("duplicate player id: {}", player.player_id),
            });
        }
        if !seats.insert(player.seat) {
            return Err(ValidationError::BadPlayerData {
                message: format!("duplicate seat: {}", player.seat),
            });
        }
    }
    for i in 0..n as u8 {
        if !seats.contains(&i) {
            return Err(ValidationError::BadPlayerData {
                message: format!("seats must be 0..{n}"),
            });
        }
    }

    for player in &view.players {
        if DeckDesign::for_seat(player.seat) != Some(player.deck_design) {
            return Err(ValidationError::BadPlayerData {
                message: format!("deck design does not match seat {}", player.seat),
            });
        }
    }

    let expected_posts = if n == 2 { 5usize } else { 3usize };
    for player in &view.players {
        if player.post_piles.len() != expected_posts {
            return Err(ValidationError::BadPlayerData {
                message: format!(
                    "player {} has {} post piles, expected {}",
                    player.player_id,
                    player.post_piles.len(),
                    expected_posts
                ),
            });
        }
    }

    // blitz/wood count consistency and ownership
    for player in &view.players {
        if player.blitz_count > 10 {
            return Err(ValidationError::InconsistentCount {
                message: format!(
                    "player {} blitz_count {} exceeds deck size",
                    player.player_id, player.blitz_count
                ),
            });
        }
        if player.wood_count > 30 {
            return Err(ValidationError::InconsistentCount {
                message: format!(
                    "player {} wood_count {} exceeds deck size",
                    player.player_id, player.wood_count
                ),
            });
        }
        if player.hand_count > 30 {
            return Err(ValidationError::InconsistentCount {
                message: format!(
                    "player {} hand_count {} exceeds deck size",
                    player.player_id, player.hand_count
                ),
            });
        }
        let blitz_ok = (player.blitz_count == 0) == player.blitz_top.is_none();
        if !blitz_ok {
            return Err(ValidationError::InconsistentCount {
                message: format!(
                    "player {} blitz_count {} disagrees with blitz_top",
                    player.player_id, player.blitz_count
                ),
            });
        }
        if let Some(card) = &player.blitz_top {
            if card.owner != player.player_id {
                return Err(ValidationError::BadPlayerData {
                    message: format!(
                        "player {} blitz_top owned by {}",
                        player.player_id, card.owner
                    ),
                });
            }
        }
        let wood_ok = (player.wood_count == 0) == player.wood_top.is_none();
        if !wood_ok {
            return Err(ValidationError::InconsistentCount {
                message: format!(
                    "player {} wood_count {} disagrees with wood_top",
                    player.player_id, player.wood_count
                ),
            });
        }
        if let Some(card) = &player.wood_top {
            if card.owner != player.player_id {
                return Err(ValidationError::BadPlayerData {
                    message: format!(
                        "player {} wood_top owned by {}",
                        player.player_id, card.owner
                    ),
                });
            }
        }
        for pile in &player.post_piles {
            for card in pile {
                if card.owner != player.player_id {
                    return Err(ValidationError::BadPlayerData {
                        message: format!(
                            "player {} post pile contains card owned by {}",
                            player.player_id, card.owner
                        ),
                    });
                }
            }
        }
    }

    // scores: one per player
    if view.scores.len() != n {
        return Err(ValidationError::BadPlayerData {
            message: format!("expected {} scores, got {}", n, view.scores.len()),
        });
    }
    let mut score_ids: HashSet<String> = HashSet::new();
    for score in &view.scores {
        if !score_ids.insert(score.player_id.clone()) {
            return Err(ValidationError::BadPlayerData {
                message: format!("duplicate score entry: {}", score.player_id),
            });
        }
    }
    for score in &view.scores {
        if !player_ids.contains(&score.player_id) {
            return Err(ValidationError::BadPlayerData {
                message: format!("score for unknown player: {}", score.player_id),
            });
        }
    }
    for player in &view.players {
        if !score_ids.contains(&player.player_id) {
            return Err(ValidationError::BadPlayerData {
                message: format!("missing score for player {}", player.player_id),
            });
        }
    }

    let known_players: HashSet<String> = player_ids.clone();

    // card identity helper
    let check_card = |card: &PublicCard| -> Result<(), ValidationError> {
        if !(1..=10).contains(&card.number) {
            return Err(ValidationError::BadPlayerData {
                message: format!("card number out of range: {}", card.number),
            });
        }
        if !known_players.contains(&card.owner) {
            return Err(ValidationError::BadPlayerData {
                message: format!("unknown card owner: {}", card.owner),
            });
        }
        let expected_id = format!("{}:{}:{}", card.owner, color_str(card.color), card.number);
        if card.id != expected_id {
            return Err(ValidationError::BadPlayerData {
                message: format!(
                    "card id {} does not match expected {}",
                    card.id, expected_id
                ),
            });
        }
        Ok(())
    };

    // validate cards in post piles + tops
    for player in &view.players {
        for pile in &player.post_piles {
            for card in pile {
                check_card(card)?;
            }
        }
        if let Some(card) = &player.blitz_top {
            check_card(card)?;
        }
        if let Some(card) = &player.wood_top {
            check_card(card)?;
        }
    }

    // dutch piles
    for color in [
        CardColor::Blue,
        CardColor::Red,
        CardColor::Yellow,
        CardColor::Green,
    ] {
        let piles = view.dutch_piles.piles_for(color);
        if piles.len() > 4 {
            return Err(ValidationError::MalformedPile {
                message: format!("too many {color:?} Dutch piles: {}", piles.len()),
            });
        }
        for pile in piles {
            if pile.cards.is_empty() {
                return Err(ValidationError::MalformedPile {
                    message: "empty Dutch pile".to_owned(),
                });
            }
            for card in &pile.cards {
                if card.color != color {
                    return Err(ValidationError::MalformedPile {
                        message: format!("card color {:?} in {color:?} Dutch pile", card.color),
                    });
                }
                check_card(card)?;
            }
            for (i, card) in pile.cards.iter().enumerate() {
                if card.number != (i as u8 + 1) {
                    return Err(ValidationError::MalformedPile {
                        message: format!(
                            "Dutch pile not consecutive 1..10 (got {} at position {})",
                            card.number, i
                        ),
                    });
                }
            }
            let last = pile.cards.last().unwrap().number;
            match pile.top {
                Some(top) if top == last => {}
                Some(top) => {
                    return Err(ValidationError::MalformedPile {
                        message: format!("Dutch top {top} does not match last {last}"),
                    });
                }
                None => {
                    return Err(ValidationError::MalformedPile {
                        message: "non-empty Dutch pile has no top".to_owned(),
                    });
                }
            }
            if pile.complete != (last == 10) {
                return Err(ValidationError::MalformedPile {
                    message: format!(
                        "Dutch complete {} does not match top {}",
                        pile.complete, last
                    ),
                });
            }
            if pile.complete && pile.cards.len() != 10 {
                return Err(ValidationError::MalformedPile {
                    message: "complete Dutch pile must have 10 cards".to_owned(),
                });
            }
        }
    }

    // duplicate visible ids: Dutch piles + all player tops (blitz/wood/post tops)
    let mut visible_ids: Vec<String> = Vec::new();
    for color in [
        CardColor::Blue,
        CardColor::Red,
        CardColor::Yellow,
        CardColor::Green,
    ] {
        for pile in view.dutch_piles.piles_for(color) {
            for card in &pile.cards {
                visible_ids.push(card.id.clone());
            }
        }
    }
    for player in &view.players {
        if let Some(card) = &player.blitz_top {
            visible_ids.push(card.id.clone());
        }
        if let Some(card) = &player.wood_top {
            visible_ids.push(card.id.clone());
        }
        for pile in &player.post_piles {
            if let Some(card) = pile.last() {
                visible_ids.push(card.id.clone());
            }
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    for id in visible_ids {
        if !seen.insert(id.clone()) {
            return Err(ValidationError::DuplicateVisibleCard { id });
        }
    }

    Ok(())
}

fn color_str(color: CardColor) -> &'static str {
    match color {
        CardColor::Blue => "blue",
        CardColor::Red => "red",
        CardColor::Yellow => "yellow",
        CardColor::Green => "green",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{DutchPileView, PlayerView};

    fn make_valid_view() -> PublicGameView {
        let p0 = "p0".to_owned();
        let p1 = "p1".to_owned();
        // minimal 2-player view
        let post0 = vec![vec![PublicCard {
            id: format!("{p0}:blue:2"),
            owner: p0.clone(),
            color: CardColor::Blue,
            number: 2,
        }]];
        // pad to 5 post piles for 2 players
        let mut post_piles0 = post0;
        while post_piles0.len() < 5 {
            post_piles0.push(vec![]);
        }
        let mut post_piles1 = vec![vec![PublicCard {
            id: format!("{p1}:red:2"),
            owner: p1.clone(),
            color: CardColor::Red,
            number: 2,
        }]];
        while post_piles1.len() < 5 {
            post_piles1.push(vec![]);
        }

        let mut dutch = dutch_blitz_protocol::DutchPilesView::empty();
        dutch.blue.push(DutchPileView {
            cards: vec![PublicCard {
                id: format!("{p0}:blue:1"),
                owner: p0.clone(),
                color: CardColor::Blue,
                number: 1,
            }],
            top: Some(1),
            complete: false,
        });

        PublicGameView {
            game_id: "game-1".to_owned(),
            phase: GamePhase::InProgress,
            round: 1,
            target_score: 75,
            post_refill: dutch_blitz_protocol::PostRefill::Manual,
            state_version: 1,
            started_at: None,
            scores: vec![
                PlayerScoreView {
                    player_id: p0.clone(),
                    name: "P0".to_owned(),
                    score: 0,
                    round_score: 0,
                },
                PlayerScoreView {
                    player_id: p1.clone(),
                    name: "P1".to_owned(),
                    score: 0,
                    round_score: 0,
                },
            ],
            dutch_piles: dutch,
            players: vec![
                PlayerView {
                    player_id: p0.clone(),
                    name: "P0".to_owned(),
                    seat: 0,
                    deck_design: DeckDesign::Pump,
                    post_piles: post_piles0,
                    blitz_count: 2,
                    blitz_top: Some(PublicCard {
                        id: format!("{p0}:yellow:4"),
                        owner: p0.clone(),
                        color: CardColor::Yellow,
                        number: 4,
                    }),
                    wood_count: 1,
                    wood_top: Some(PublicCard {
                        id: format!("{p0}:green:5"),
                        owner: p0.clone(),
                        color: CardColor::Green,
                        number: 5,
                    }),
                    hand_count: 3,
                },
                PlayerView {
                    player_id: p1.clone(),
                    name: "P1".to_owned(),
                    seat: 1,
                    deck_design: DeckDesign::Carriage,
                    post_piles: post_piles1,
                    blitz_count: 0,
                    blitz_top: None,
                    wood_count: 0,
                    wood_top: None,
                    hand_count: 4,
                },
            ],
            blitzer: None,
            winners: vec![],
        }
    }

    #[test]
    fn valid_snapshot_validates() {
        let view = make_valid_view();
        assert!(validate(&view).is_ok());
        let snap = GameSnapshot::from(view.clone());
        assert!(validate(&snap).is_ok());
    }

    #[test]
    fn validation_uses_only_public_view() {
        // `validate` accepts only `&GameSnapshot`/`&PublicGameView`, both of which
        // expose public fields only; no hidden Blitz card identities are available
        // on these types, so validation cannot consult them by construction.
        let view = make_valid_view();
        assert!(validate(&view).is_ok());
    }

    #[test]
    fn duplicate_visible_card_errors() {
        let mut view = make_valid_view();
        // duplicate blitz_top id with dutch pile? Use an existing id in dutch? Instead duplicate between two tops.
        view.players[0].wood_top = Some(PublicCard {
            id: view.players[0].blitz_top.clone().unwrap().id.clone(),
            owner: view.players[0].player_id.clone(),
            color: view.players[0].blitz_top.clone().unwrap().color,
            number: view.players[0].blitz_top.clone().unwrap().number,
        });
        // fix id identity: owner color number already match blitz_top, so duplicate id
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::DuplicateVisibleCard { .. }));
    }

    #[test]
    fn inconsistent_count_errors() {
        let mut view = make_valid_view();
        view.players[0].blitz_count = 0;
        // blitz_top still Some
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::InconsistentCount { .. }));
    }

    #[test]
    fn malformed_pile_errors() {
        let mut view = make_valid_view();
        view.dutch_piles.blue[0].cards[0].id = format!("{}:blue:5", view.players[0].player_id);
        view.dutch_piles.blue[0].cards[0].number = 5; // break consecutiveness
                                                      // top still 3 -> malformed
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::MalformedPile { .. }));
    }

    #[test]
    fn bad_player_data_errors() {
        let mut view = make_valid_view();
        view.players[0].player_id = "unknown-owner".to_owned();
        // card owner still p0 -> unknown owner
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::BadPlayerData { .. }));
    }

    #[test]
    fn bad_game_metadata_errors() {
        let mut view = make_valid_view();
        view.target_score = 0;
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::BadGameMetadata { .. }));
    }

    #[test]
    fn too_many_dutch_piles_errors() {
        let mut view = make_valid_view();
        for _ in 0..5 {
            view.dutch_piles.blue.push(DutchPileView {
                cards: vec![PublicCard {
                    id: format!("{}:blue:1", view.players[0].player_id),
                    owner: view.players[0].player_id.clone(),
                    color: CardColor::Blue,
                    number: 1,
                }],
                top: Some(1),
                complete: false,
            });
        }
        // This creates duplicate visible ids too; but piles count >4 should trigger first? Order: dutch piles loop checks count before duplicates, yes.
        let err = validate(&view).unwrap_err();
        assert!(matches!(err, ValidationError::MalformedPile { .. }));
    }

    #[test]
    fn zero_blitz_count_with_top_none_ok() {
        let view = make_valid_view();
        // p1 already has 0 count and None top
        assert!(validate(&view).is_ok());
    }
}
