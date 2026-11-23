//! Player feature extraction for feature schema v1.

use crate::features::{card_encoder::color_index, validation::GameViewRef};
use dutch_blitz_protocol::PublicCard;

use super::state_encoder::Normalization;

/// Number of players represented in the fixed schema.
pub const NUM_PLAYERS: usize = 4;
/// Features per player.
pub const PLAYER_FEATURES: usize = 38;
/// Total player group length.
pub const PLAYER_GROUP_LEN: usize = NUM_PLAYERS * PLAYER_FEATURES;

/// Encode the player group (seat order) into a dense vector of length 152.
pub fn encode_player_group<T>(view: &T, norm: &Normalization) -> Vec<f32>
where
    T: GameViewRef,
{
    let view = view.as_game_view();
    let target = view.target_score.max(1) as f32;
    let mut out = vec![0.0f32; PLAYER_GROUP_LEN];

    // score lookup by player id
    for seat in 0..NUM_PLAYERS {
        let base = seat * PLAYER_FEATURES;
        let player = view.players.iter().find(|p| p.seat == seat as u8);
        let Some(player) = player else {
            continue;
        };

        let score = view
            .scores
            .iter()
            .find(|s| s.player_id == player.player_id)
            .map(|s| s.score as f32)
            .unwrap_or(0.0);
        let round_score = view
            .scores
            .iter()
            .find(|s| s.player_id == player.player_id)
            .map(|s| s.round_score as f32)
            .unwrap_or(0.0);

        out[base] = score / target;
        out[base + 1] = round_score / target;

        out[base + 2] = (player.blitz_count as f32 / norm.max_blitz_count.max(1.0)).clamp(0.0, 1.0);
        out[base + 3] = (player.wood_count as f32 / norm.max_wood_count.max(1.0)).clamp(0.0, 1.0);
        out[base + 4] = (player.hand_count as f32 / norm.max_hand_count.max(1.0)).clamp(0.0, 1.0);

        for (i, pile) in player.post_piles.iter().take(3).enumerate() {
            out[base + 5 + i] = (pile.len() as f32 / norm.max_post_count.max(1.0)).clamp(0.0, 1.0);
        }

        // presence masks
        let blitz_present = player.blitz_top.is_some();
        let wood_present = player.wood_top.is_some();
        out[base + 8] = if blitz_present { 1.0 } else { 0.0 };
        out[base + 9] = if wood_present { 1.0 } else { 0.0 };
        for i in 0..3 {
            let top = player.post_piles.get(i).and_then(|p| p.last());
            out[base + 10 + i] = if top.is_some() { 1.0 } else { 0.0 };
        }

        // top-card color one-hot + number for 5 tops: blitz, wood, post0, post1, post2
        // blitz
        fill_top(&mut out, base + 13, player.blitz_top.as_ref());
        // wood
        fill_top(&mut out, base + 18, player.wood_top.as_ref());
        // posts
        for i in 0..3 {
            let top = player.post_piles.get(i).and_then(|p| p.last());
            fill_top(&mut out, base + 23 + i * 5, top);
        }
    }

    out
}

fn fill_top(out: &mut [f32], base: usize, top: Option<&PublicCard>) {
    // color one-hot (4) + number (1)
    if let Some(card) = top {
        let ci = color_index(card.color);
        if ci < 4 {
            out[base + ci] = 1.0;
        }
        out[base + 4] = card.number as f32 / 10.0;
    }
}
