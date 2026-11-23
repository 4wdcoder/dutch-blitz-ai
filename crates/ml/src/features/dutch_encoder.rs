//! Central Dutch pile feature extraction for feature schema v1.

use crate::features::validation::GameViewRef;
use dutch_blitz_protocol::CardColor;

use super::state_encoder::Normalization;

/// Number of central Dutch features.
pub const DUTCH_GROUP_LEN: usize = 64;

/// Encode the central Dutch group into a dense vector of length 64.
pub fn encode_dutch_group<T>(view: &T, norm: &Normalization) -> Vec<f32>
where
    T: GameViewRef,
{
    let view = view.as_game_view();
    let mut out = vec![0.0f32; DUTCH_GROUP_LEN];

    let colors = [
        CardColor::Blue,
        CardColor::Red,
        CardColor::Yellow,
        CardColor::Green,
    ];
    for (ci, color) in colors.iter().enumerate() {
        let piles = view.dutch_piles.piles_for(*color);
        for slot in 0..4usize {
            let base = (ci * 4 + slot) * 4;
            if slot >= piles.len() {
                continue;
            }
            let pile = &piles[slot];
            out[base] = 1.0; // occupied
            let top = pile.top.unwrap_or(0) as f32;
            out[base + 1] = (top / 10.0).clamp(0.0, 1.0);
            out[base + 2] =
                (pile.cards.len() as f32 / norm.max_dutch_pile_count.max(1.0)).clamp(0.0, 1.0);
            out[base + 3] = if pile.complete { 1.0 } else { 0.0 };
        }
    }
    out
}
