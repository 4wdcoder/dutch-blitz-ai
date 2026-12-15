//! Combined state encoding for feature schema v1.

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

use crate::features::card_encoder::{CardLocationFeatures, CARD_COUNT, LOCATION_CLASSES};
use crate::features::context_encoder::{encode_context_group, CONTEXT_GROUP_LEN};
use crate::features::dutch_encoder::{encode_dutch_group, DUTCH_GROUP_LEN};
use crate::features::player_encoder::{encode_player_group, PLAYER_GROUP_LEN};
use crate::features::schema::FeatureSchema;
use crate::features::validation::GameViewRef;

pub const CARD_GROUP_LEN: usize = CARD_COUNT * LOCATION_CLASSES; // 3520
pub const NONCARD_GROUP_LEN: usize = PLAYER_GROUP_LEN + DUTCH_GROUP_LEN + CONTEXT_GROUP_LEN; // 225
pub const TOTAL_DIM: usize = CARD_GROUP_LEN + NONCARD_GROUP_LEN; // 3745

/// Normalization parameters for feature schema v1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Normalization {
    pub max_round: f32,
    pub max_target_score: f32,
    pub max_blitz_count: f32,
    pub max_wood_count: f32,
    pub max_hand_count: f32,
    pub max_post_count: f32,
    pub max_dutch_pile_count: f32,
    pub max_completed_piles: f32,
    pub max_total_dutch_cards: f32,
}

impl Default for Normalization {
    fn default() -> Self {
        Self {
            max_round: 10.0,
            max_target_score: 100.0,
            max_blitz_count: 10.0,
            max_wood_count: 30.0,
            max_hand_count: 30.0,
            max_post_count: 10.0,
            max_dutch_pile_count: 10.0,
            max_completed_piles: 16.0,
            max_total_dutch_cards: 160.0,
        }
    }
}

/// Whether each non-card feature slot is binary (true) or numeric (false).
/// Length NONCARD_GROUP_LEN, in group order. Cached because the layout is fixed.
pub fn noncard_is_binary() -> &'static [bool] {
    static MASK: LazyLock<Vec<bool>> = LazyLock::new(|| {
        let mut v = Vec::with_capacity(NONCARD_GROUP_LEN);
        for _ in 0..4usize {
            let mut player = vec![false; 38];
            for (i, slot) in player.iter_mut().enumerate() {
                if !matches!(i, 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 17 | 22 | 27 | 32 | 37) {
                    *slot = true;
                }
            }
            v.extend_from_slice(&player);
        }
        for _ in 0..16usize {
            v.push(true);
            v.push(false);
            v.push(false);
            v.push(true);
        }
        v.push(false);
        v.push(false);
        v.extend(std::iter::repeat_n(true, 5));
        v.push(false);
        v.push(false);
        debug_assert_eq!(v.len(), NONCARD_GROUP_LEN);
        v
    });
    &MASK
}

/// Compact + split encoded state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodedState {
    pub card_classes: Vec<u8>,
    pub numeric: Vec<f32>,
    pub binary: Vec<f32>,
    pub dense: Vec<f32>,
}

impl Default for EncodedState {
    fn default() -> Self {
        Self {
            card_classes: vec![0u8; CARD_COUNT],
            numeric: Vec::new(),
            binary: Vec::new(),
            dense: vec![0.0f32; TOTAL_DIM],
        }
    }
}

impl EncodedState {
    /// Expand to the full dense feature vector (group order).
    pub fn to_dense(&self) -> Vec<f32> {
        self.dense.clone()
    }

    /// Alias.
    pub fn to_dense_vec(&self) -> Vec<f32> {
        self.to_dense()
    }
}

/// State encoder.
#[derive(Debug, Clone, Default)]
pub struct StateEncoder {
    pub normalization: Normalization,
}

impl StateEncoder {
    pub fn new() -> Self {
        Self {
            normalization: Normalization::default(),
        }
    }

    pub fn with_normalization(normalization: Normalization) -> Self {
        Self { normalization }
    }

    pub fn normalization(&self) -> &Normalization {
        &self.normalization
    }

    pub fn schema(&self) -> FeatureSchema {
        FeatureSchema::v1()
    }

    /// Associated encode using default normalization.
    pub fn encode<T>(view: &T) -> EncodedState
    where
        T: GameViewRef,
    {
        Self::default().encode_view(view)
    }

    /// Encode with this encoder's normalization.
    pub fn encode_view<T>(&self, view: &T) -> EncodedState
    where
        T: GameViewRef,
    {
        encode_state_with(view, &self.normalization)
    }

    pub fn encode_with<T>(view: &T, normalization: &Normalization) -> EncodedState
    where
        T: GameViewRef,
    {
        encode_state_with(view, normalization)
    }
}

/// Free function: encode using default normalization.
pub fn encode<T>(view: &T) -> EncodedState
where
    T: GameViewRef,
{
    encode_state_with(view, &Normalization::default())
}

/// Free function alias.
pub fn encode_state<T>(view: &T) -> EncodedState
where
    T: GameViewRef,
{
    encode(view)
}

pub fn encode_state_with<T>(view: &T, norm: &Normalization) -> EncodedState
where
    T: GameViewRef,
{
    let card_features = CardLocationFeatures::encode(view);
    let card_classes = card_features.classes.to_vec();

    // card dense
    let mut dense = vec![0.0f32; TOTAL_DIM];
    for card in 0..CARD_COUNT {
        let class = card_classes[card] as usize;
        if class < LOCATION_CLASSES {
            dense[card * LOCATION_CLASSES + class] = 1.0;
        }
    }

    let player_group = encode_player_group(view, norm);
    let dutch_group = encode_dutch_group(view, norm);
    let context_group = encode_context_group(view, norm);

    let off_b = CARD_GROUP_LEN;
    let off_c = off_b + PLAYER_GROUP_LEN;
    let off_d = off_c + DUTCH_GROUP_LEN;
    for (i, v) in player_group.iter().enumerate() {
        dense[off_b + i] = *v;
    }
    for (i, v) in dutch_group.iter().enumerate() {
        dense[off_c + i] = *v;
    }
    for (i, v) in context_group.iter().enumerate() {
        dense[off_d + i] = *v;
    }

    // derive numeric/binary values from non-card dense
    let noncard = &dense[CARD_GROUP_LEN..];
    let mask = noncard_is_binary();
    assert_eq!(mask.len(), noncard.len());
    let mut numeric_values = Vec::new();
    let mut binary_values = Vec::new();
    for (val, &is_bin) in noncard.iter().zip(mask.iter()) {
        if is_bin {
            binary_values.push(*val);
        } else {
            numeric_values.push(*val);
        }
    }

    EncodedState {
        card_classes,
        numeric: numeric_values,
        binary: binary_values,
        dense,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dutch_blitz_protocol::{DutchPileView, GamePhase, PlayerView, PublicCard, PublicGameView};

    fn make_view() -> PublicGameView {
        let p0 = "p0".to_owned();
        let p1 = "p1".to_owned();
        let mut post0 = vec![vec![]; 3];
        post0[0] = vec![PublicCard {
            id: format!("{p0}:blue:2"),
            owner: p0.clone(),
            color: dutch_blitz_protocol::CardColor::Blue,
            number: 2,
        }];
        let mut post1 = vec![vec![]; 3];
        post1[1] = vec![PublicCard {
            id: format!("{p1}:red:3"),
            owner: p1.clone(),
            color: dutch_blitz_protocol::CardColor::Red,
            number: 3,
        }];

        let mut dutch = dutch_blitz_protocol::DutchPilesView::empty();
        dutch.blue.push(DutchPileView {
            cards: vec![PublicCard {
                id: format!("{p0}:blue:1"),
                owner: p0.clone(),
                color: dutch_blitz_protocol::CardColor::Blue,
                number: 1,
            }],
            top: Some(1),
            complete: false,
        });

        PublicGameView {
            game_id: "g".to_owned(),
            phase: GamePhase::InProgress,
            round: 2,
            target_score: 75,
            post_refill: dutch_blitz_protocol::PostRefill::Manual,
            state_version: 1,
            started_at: None,
            scores: vec![
                dutch_blitz_protocol::PlayerScoreView {
                    player_id: p0.clone(),
                    name: "P0".to_owned(),
                    score: 10,
                    round_score: 5,
                },
                dutch_blitz_protocol::PlayerScoreView {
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
                    deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                    post_piles: post0,
                    blitz_count: 2,
                    blitz_top: Some(PublicCard {
                        id: format!("{p0}:yellow:4"),
                        owner: p0.clone(),
                        color: dutch_blitz_protocol::CardColor::Yellow,
                        number: 4,
                    }),
                    wood_count: 1,
                    wood_top: Some(PublicCard {
                        id: format!("{p0}:green:5"),
                        owner: p0.clone(),
                        color: dutch_blitz_protocol::CardColor::Green,
                        number: 5,
                    }),
                    hand_count: 3,
                },
                PlayerView {
                    player_id: p1.clone(),
                    name: "P1".to_owned(),
                    seat: 1,
                    deck_design: dutch_blitz_protocol::DeckDesign::Carriage,
                    post_piles: post1,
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
    fn dimension() {
        let view = make_view();
        let state = StateEncoder::encode(&view);
        let schema = FeatureSchema::v1();
        assert_eq!(state.to_dense().len(), schema.input_dim);
        assert_eq!(schema.input_dim, TOTAL_DIM);
        assert_eq!(
            state.numeric.len() + state.binary.len() + CARD_COUNT * LOCATION_CLASSES,
            TOTAL_DIM
        );
    }

    #[test]
    fn deterministic() {
        let view = make_view();
        let a = StateEncoder::encode(&view);
        let b = StateEncoder::encode(&view);
        assert_eq!(a, b);
    }

    #[test]
    fn ranges_finite() {
        let view = make_view();
        let state = StateEncoder::encode(&view);
        for v in state.to_dense() {
            assert!(v.is_finite());
        }
        for v in &state.numeric {
            assert!(v.is_finite());
        }
        for v in &state.binary {
            assert!(*v == 0.0 || *v == 1.0);
        }
    }

    #[test]
    fn absent_top_masks() {
        let view = make_view();
        let state = StateEncoder::encode(&view);
        let base = 3520 + 38;
        assert_eq!(state.to_dense()[base + 8], 0.0);
    }

    #[test]
    fn score_mapping() {
        let view = make_view();
        let state = StateEncoder::encode(&view);
        let base = 3520;
        assert!((state.to_dense()[base] - 10.0 / 75.0).abs() < 1e-6);
        assert!((state.to_dense()[base + 1] - 5.0 / 75.0).abs() < 1e-6);
    }

    #[test]
    fn context_encoding() {
        let view = make_view();
        let state = StateEncoder::encode(&view);
        let off = 3736;
        assert!((state.to_dense()[off] - 0.2).abs() < 1e-6);
        assert_eq!(state.to_dense()[off + 4], 1.0);
        assert_eq!(state.to_dense()[off + 7], 0.0);
    }

    #[test]
    fn no_terminal_outcome() {
        let base_view = make_view();
        let base_dense = StateEncoder::encode(&base_view).to_dense();

        let mut changed = base_view.clone();
        changed.winners = vec!["p0".to_owned()];
        changed.blitzer = Some("p0".to_owned());
        // phase unchanged, so inputs must be identical
        let changed_dense = StateEncoder::encode(&changed).to_dense();
        assert_eq!(base_dense, changed_dense);
    }

    #[test]
    fn schema_roundtrip() {
        let schema = FeatureSchema::v1();
        let json = serde_json::to_string(&schema).unwrap();
        let back: FeatureSchema = serde_json::from_str(&json).unwrap();
        assert_eq!(schema, back);
        assert_eq!(back.input_dim, TOTAL_DIM);
    }

    #[test]
    fn normalization_roundtrip() {
        let n = Normalization::default();
        let json = serde_json::to_string(&n).unwrap();
        let back: Normalization = serde_json::from_str(&json).unwrap();
        assert_eq!(n, back);
    }
}
