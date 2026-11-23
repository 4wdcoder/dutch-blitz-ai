//! Context (game-level) feature extraction for feature schema v1.

use crate::features::validation::GameViewRef;

use super::state_encoder::Normalization;

/// Number of context features.
pub const CONTEXT_GROUP_LEN: usize = 9;

/// Encode the context group into a dense vector of length 9.
pub fn encode_context_group<T>(view: &T, norm: &Normalization) -> Vec<f32>
where
    T: GameViewRef,
{
    let view = view.as_game_view();
    let mut out = vec![0.0f32; CONTEXT_GROUP_LEN];

    out[0] = (view.round as f32 / norm.max_round.max(1.0)).clamp(0.0, 1.0);
    out[1] = (view.target_score as f32 / norm.max_target_score.max(1.0)).clamp(0.0, 1.0);

    // phase one-hot (5)
    let phase_idx = match view.phase {
        dutch_blitz_protocol::GamePhase::Waiting => 0,
        dutch_blitz_protocol::GamePhase::Ready => 1,
        dutch_blitz_protocol::GamePhase::InProgress => 2,
        dutch_blitz_protocol::GamePhase::RoundOver => 3,
        dutch_blitz_protocol::GamePhase::Finished => 4,
    };
    out[2 + phase_idx] = 1.0;

    // completed pile count
    let completed: usize = view
        .dutch_piles
        .blue
        .iter()
        .chain(view.dutch_piles.red.iter())
        .chain(view.dutch_piles.yellow.iter())
        .chain(view.dutch_piles.green.iter())
        .filter(|p| p.complete)
        .count();
    out[7] = (completed as f32 / norm.max_completed_piles.max(1.0)).clamp(0.0, 1.0);

    // total dutch-pile cards
    let total: usize = view
        .dutch_piles
        .blue
        .iter()
        .chain(view.dutch_piles.red.iter())
        .chain(view.dutch_piles.yellow.iter())
        .chain(view.dutch_piles.green.iter())
        .map(|p| p.cards.len())
        .sum();
    out[8] = (total as f32 / norm.max_total_dutch_cards.max(1.0)).clamp(0.0, 1.0);

    out
}
